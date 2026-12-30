//! Exact owner-local Session/PTY installation and publication.
#[path = "project_catalog.rs"]
mod project_catalog;
pub(crate) use project_catalog::owner_host_project_catalog;

use super::workspace::{
    save_resumed_workspace_projection, save_start_work_workspace_projection,
    save_workspace_launch_projection, WorkspaceLaunchProjectionKind,
};
use super::{launch_finalization::*, launch_payload::*, ActiveLaunchHandshakeCleanup};
use crate::execution_environments::companies;
use crate::launch_runtime::same_worktree_path;
use crate::session_launch::{
    durable_launch_recovery_exists, recovery::clear_durable_launch_recovery,
};
use crate::WindowProcessStatus;
use gwt_terminal::Pane;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub(crate) fn prepare_owner_shell_launch(
    project_root: &Path,
    config: &mut crate::launch_wizard::ShellLaunchConfig,
    current: &AtomicBool,
    mut progress: impl FnMut(crate::launch_stage::LaunchStage),
) -> Result<ProcessLaunch, String> {
    if !current.load(Ordering::Acquire) {
        return Err("shell launch cancelled before preparation".into());
    }
    progress(crate::launch_stage::LaunchStage::Worktree);
    let worktree_hold =
        crate::launch_runtime::resolve_and_hold_shell_launch_worktree(project_root, config)?;
    let worktree_path = config
        .working_dir
        .clone()
        .unwrap_or_else(|| project_root.into());
    if !current.load(Ordering::Acquire) {
        return Err("shell launch cancelled after worktree resolution".into());
    }
    if worktree_path.join(".git").exists() {
        crate::managed_assets::prepare_shell_git_hooks(&worktree_path, || {
            current.load(Ordering::Acquire)
        })
        .map_err(|error| {
            format!(
                "Git hook preparation failed for {}: {error}",
                worktree_path.display()
            )
        })?;
    }
    gwt_agent::LaunchEnvironment::from_active_profile(
        &gwt_core::paths::gwt_config_path(),
        config.runtime_target,
    )?
    .with_project_root(&worktree_path)
    .apply_to_parts(&mut config.env_vars, &mut config.remove_env);
    let mut launch = crate::launch_runtime::build_shell_process_launch_with_stages(
        project_root,
        config,
        &mut progress,
    )?;
    if !current.load(Ordering::Acquire) {
        return Err("shell launch cancelled before PTY spawn".into());
    }
    launch.worktree_hold = worktree_hold;
    Ok(launch)
}

#[derive(Clone)]
pub(crate) struct OwnerSavedSessionRestore {
    pub request: serde_json::Value,
    pub source: gwt_agent::Session,
    pub origin: gwt_agent::SessionLaunchOrigin,
    pub account_switch: Option<(String, gwt_agent::AccountSwitchReason)>,
    pub registry: Arc<std::sync::Mutex<crate::WindowRegistry>>,
    pub placeholders: Vec<crate::PersistedWindowState>,
    pub worktree_reserved: bool,
    pub registry_after: Option<Result<crate::PersistedWindowRegistry, String>>,
    pub launch_started: bool,
    pub member_reservation: Option<(String, String)>,
    pub pm_prior_assignment: Option<crate::agent_names::AgentMemberAssignment>,
    pub refusal: Option<OwnerRestoreRefusal>,
}

#[derive(Clone, serde::Serialize)]
pub(crate) struct OwnerRestoreRefusal {
    pub message: String,
    pub code: String,
    pub remove_placeholder: bool,
    pub source_session_id: String,
    pub retryable: bool,
}

/// Why gwt did not start an agent again after it was opened, in the words the
/// person reads on its window. The code itself goes to the log.
pub fn not_started_again(code: &str) -> &'static str {
    match code {
        "completed_work_retained"
        | "landed_worktree"
        | "empty_landed_worktree"
        | "closed_work_diagnostic_retained"
        | "settled_execution" => "The work of this agent is finished, so it was not started again.",
        "closed_issue" | "closed_issue_bookkeeping_warning" => {
            "The task of this agent is closed, so it was not started again."
        }
        "no_monitor_row" | "restore_wait_ended" => {
            "This agent does not hold its task any more, so it was not started again. You can still resume it by hand."
        }
        "launch_revoked" | "revoked_launch" | "lost_ownership" => {
            "This agent does not hold its task any more, so it was not started again."
        }
        "auto_capacity_hold" | "auto_capacity_reconciliation_required" => {
            "As many agents as this computer allows were at work already, so this one was not started again."
        }
        "window_closed" => "This agent was closed before, so it was not started again.",
        "unregistered_pm" => "This was an earlier PM. The project has a newer one.",
        "interrupted_repeatedly" => INTERRUPTED_REPEATEDLY_DETAIL,
        "monitor_stopped" => {
            "The project was stopped, so this agent was not started again. Turn on Run automatically to go on."
        }
        "failure_hold" => {
            "The last attempt of this task failed, so the agent was not started again. Open the task to try again."
        }
        "needs_human" => {
            "The task waits for you, so its agent was not started again. Open the task to see what it needs."
        }
        "execution_blocked" => {
            "The task is stuck, so its agent was not started again. Open the task to see what it waits for."
        }
        "fresh_session_required" => {
            "This conversation has ended. The task goes on with a new agent."
        }
        _ => {
            "gwt could not read what this agent was working on, so it did not start it again. It tries again the next time gwt opens."
        }
    }
}

/// Shown on the paused window of a conversation that needs a person now.
pub const INTERRUPTED_REPEATEDLY_DETAIL: &str =
    "This agent was interrupted again after it had been resumed automatically, \
     so it stays paused. Resume it when you want it to try again.";

/// Known restore admission decisions that do not describe a failed launch.
pub fn is_expected_restore_exclusion(code: &str) -> bool {
    matches!(
        code,
        "auto_capacity_hold"
            | "auto_capacity_reconciliation_required"
            | "closed_work_diagnostic_retained"
            | "completed_work_retained"
            | "execution_blocked"
            | "landed_worktree"
            | "empty_landed_worktree"
            | "settled_execution"
            | "closed_issue"
            | "closed_issue_bookkeeping_warning"
            | "revoked_launch"
            | "lost_ownership"
            | "monitor_stopped"
            | "launch_revoked"
            | "unregistered_pm"
            | "window_closed"
            | "interrupted_repeatedly"
    )
}

impl OwnerSavedSessionRestore {
    pub fn refuse(&mut self, code: &str, message: impl Into<String>, retryable: bool) -> String {
        let message = message.into();
        self.refusal = Some(OwnerRestoreRefusal {
            message: message.clone(),
            code: code.into(),
            remove_placeholder: false,
            source_session_id: self.source.id.clone(),
            retryable,
        });
        message
    }
    pub fn outcome(&self, detail: &str) -> serde_json::Value {
        let refusal = self.refusal.clone().unwrap_or_else(|| OwnerRestoreRefusal {
            message: detail.into(),
            code: "restore_launch_failed".into(),
            remove_placeholder: false,
            source_session_id: self.source.id.clone(),
            retryable: restore_failure_is_retryable(detail),
        });
        serde_json::json!({"restore_refusal":refusal})
    }
}

/// Issue #8623: a PM whose conversation cannot resume starts a new one, but
/// only for a refusal that says a retry would not help.
fn restore_failure_is_retryable(detail: &str) -> bool {
    !crate::account_switch::refuses_conversation_account(detail)
}

pub(crate) fn mark_restore_source_completed_exact(
    sessions_dir: &Path,
    expected: &gwt_agent::Session,
) -> Result<(), String> {
    let outcome = gwt_agent::update_session_if_matches_with(
        sessions_dir,
        expected,
        |current, expected| {
            Ok(current.id == expected.id
                && current.created_at == expected.created_at
                && current.worktree_path == expected.worktree_path
                && current.project_state_root == expected.project_state_root
                && current.repo_hash == expected.repo_hash
                && current.agent_id == expected.agent_id
                && current.branch == expected.branch
                && current.linked_issue_number == expected.linked_issue_number
                && current.execution_binding == expected.execution_binding)
        },
        |session| {
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.restore_window_on_startup = false;
            Ok(())
        },
    )
    .map_err(|error| error.to_string())?;
    match outcome {
        gwt_agent::SessionSnapshotUpdateOutcome::Updated(()) => Ok(()),
        gwt_agent::SessionSnapshotUpdateOutcome::SnapshotChanged => {
            Err("restore source Session changed before retirement".into())
        }
        gwt_agent::SessionSnapshotUpdateOutcome::MutationFailed(error)
        | gwt_agent::SessionSnapshotUpdateOutcome::SnapshotUnreadable(error) => {
            Err(error.to_string())
        }
    }
}

pub fn retire_restore_source_after_launch(
    sessions_dir: &Path,
    source_id: &str,
    expected_source: Option<&gwt_agent::Session>,
    launched_session_id: &str,
) -> Result<(), String> {
    if source_id == launched_session_id {
        return Ok(());
    }
    let expected = expected_source
        .filter(|snapshot| snapshot.id == source_id)
        .ok_or("restore source retirement requires its owner-captured Session snapshot")?;
    mark_restore_source_completed_exact(sessions_dir, expected)
}

fn remove_restore_placeholders(
    root: &Path,
    restore: &OwnerSavedSessionRestore,
    empty_only: bool,
) -> Result<(), String> {
    if empty_only {
        #[cfg(any(test, feature = "test-gh-guard"))]
        super::agent_frontend::run_owner_agent_cleanup_test_hook(root, &restore.source.id);
        let mut registry = restore.registry.lock().map_err(|error| error.to_string())?;
        for expected in &restore.placeholders {
            if registry
                .window(&expected.id)
                .is_some_and(|row| restore_row_is_empty(row, &restore.source.id))
            {
                registry.close_window(&expected.id);
            }
        }
        return crate::persistence::save_workspace_state_durable(
            &crate::persistence::workspace_state_path(root),
            &registry.persistable_state(),
        )
        .map_err(|error| error.to_string());
    }
    for row in &restore.placeholders {
        super::agent_dispatch::OwnedWindowRecordCleanup {
            registry: restore.registry.clone(),
            registry_path: crate::persistence::workspace_state_path(root),
            root: root.into(),
            project_key: gwt_core::paths::project_scope_hash(root).to_string(),
            canonical_id: format!("{}::{}", gwt_core::paths::project_scope_hash(root), row.id),
            expected_session_id: Some(restore.source.id.clone()),
        }
        .finish()?;
    }
    Ok(())
}

/// Issue #4735 RSR: a restore rebound to its source's current Active binding
/// keeps the source Session ID under a fresh pane. Retire only the captured
/// placeholders that are neither that pane nor another live pane, so the
/// restored Session maps to exactly one registry row.
pub(crate) fn retire_same_session_restore_placeholders(
    root: &Path,
    restore: &OwnerSavedSessionRestore,
    launched_session_id: &str,
    is_live: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let same_session = restore.source.id == launched_session_id;
    let project_key = gwt_core::paths::project_scope_hash(root).to_string();
    for row in restore
        .placeholders
        .iter()
        // The row of a released seat only stood in for this conversation.
        .filter(|row| same_session || row.released)
    {
        let canonical_id = format!("{project_key}::{}", row.id);
        if is_live(&canonical_id) {
            continue;
        }
        super::agent_dispatch::OwnedWindowRecordCleanup {
            registry: restore.registry.clone(),
            registry_path: crate::persistence::workspace_state_path(root),
            root: root.into(),
            project_key: project_key.clone(),
            canonical_id,
            expected_session_id: Some(restore.source.id.clone()),
        }
        .finish()?;
    }
    Ok(())
}

pub(crate) fn finish_owner_restore_failure(
    root: &Path,
    sessions_dir: &Path,
    restore: &mut OwnerSavedSessionRestore,
    detail: &str,
) -> Result<(), String> {
    // Issue #8949: a request that never reserved the seat may ask for one that
    // is already running. Refusing it ends nothing of that seat.
    let already_running = restore.member_reservation.is_none()
        && crate::agent_names::session_holds_open_seat(root, &restore.source.id);
    if restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore && !already_running {
        let code = restore
            .refusal
            .as_ref()
            .map_or("restore_launch_failed", |refusal| refusal.code.as_str());
        // The wait's own deadline still ends it when this write fails.
        if let Err(error) = crate::scheduler::refuse_issue_restores(
            root,
            &[(restore.source.id.clone(), code.to_string())],
        ) {
            tracing::warn!(%error, session_id = %restore.source.id, "restore wait not released");
        }
    }
    if let Some((member, reservation)) = restore.member_reservation.as_ref() {
        if crate::pm_registry::is_canonical_pm_worktree(&restore.source.worktree_path) {
            crate::agent_registry::cancel_unspawned_pm_member(
                root,
                sessions_dir,
                member,
                reservation,
                None,
                Some((&restore.source, restore.pm_prior_assignment.as_ref())),
            )
            .map_err(|error| error.to_string())?;
        } else {
            crate::agent_names::release_project_member(root, sessions_dir, member, reservation)?;
        }
        restore.member_reservation = None;
        restore.pm_prior_assignment = None;
    }
    if restore.refusal.is_none() {
        let retryable = restore_failure_is_retryable(detail);
        restore.refuse("restore_launch_failed", detail, retryable);
        if restore.launch_started
            && restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore
        {
            mark_restore_source_completed_exact(sessions_dir, &restore.source)?;
            remove_restore_placeholders(root, restore, false)?;
            restore
                .refusal
                .as_mut()
                .expect("restore failure")
                .remove_placeholder = true;
        } else {
            let mut registry = restore.registry.lock().map_err(|error| error.to_string())?;
            for expected in &restore.placeholders {
                if registry
                    .window(&expected.id)
                    .is_some_and(|row| row.session_id == expected.session_id)
                {
                    registry.set_status(&expected.id, WindowProcessStatus::Error);
                }
            }
            crate::persistence::save_workspace_state_durable(
                &crate::persistence::workspace_state_path(root),
                &registry.persistable_state(),
            )
            .map_err(|error| error.to_string())?;
        }
    }
    settle_refused_restore_seat(root, sessions_dir, restore)
}

/// Issue #8949: a refused restore keeps the member for its conversation until
/// the PM decides, except when the refusal says that the work is over.
fn settle_refused_restore_seat(
    root: &Path,
    sessions_dir: &Path,
    restore: &OwnerSavedSessionRestore,
) -> Result<(), String> {
    let finished = restore.refusal.as_ref().is_some_and(|refusal| {
        matches!(
            refusal.code.as_str(),
            "settled_execution"
                | "closed_issue"
                | "closed_issue_bookkeeping_warning"
                | "closed_work_diagnostic_retained"
                | "completed_work_retained"
                | "revoked_launch"
                | "launch_revoked"
                | "lost_ownership"
        )
    });
    // This refusal only reads the mark that an earlier refusal or the close of
    // the window removed; each of those settled the seat by itself.
    let settled = restore
        .refusal
        .as_ref()
        .is_some_and(|refusal| refusal.code == "window_closed");
    // A Session still marked for restore waits by its own record.
    let retried = !finished
        && gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", restore.source.id)))
            .is_ok_and(|session| session.restore_window_on_startup);
    if settled || retried || crate::pm_registry::is_pm_worktree(&restore.source.worktree_path) {
        return Ok(());
    }
    let waits =
        crate::agent_names::settle_refused_seat(root, sessions_dir, &restore.source.id, finished)?
            && !finished;
    if waits {
        // Its place is taken for as long as it waits, and no work is done there.
        let places = crate::machine_agent_settings::load().and_then(|policy| {
            policy
                .and_then(|policy| policy.worker_count)
                .map_or(Ok(true), crate::agent_names::ensure_places)
        });
        if let Err(error) = places {
            tracing::warn!(%error, "no place was made beside a conversation that waits");
        }
    }
    Ok(())
}

/// Preserve the existing local landed-worktree refusal without fetching.
pub fn landed_restore_refusal(
    session: &gwt_agent::Session,
    project_root: &Path,
    placeholder_known_empty: bool,
) -> Option<&'static str> {
    // `None`: Git could not compare, as when the branch is not on the remote.
    let landed_on = |base: &str| {
        gwt_core::process::run_git_logged(
            &[
                "merge-base",
                "--is-ancestor",
                "HEAD",
                &format!("refs/remotes/{base}"),
            ],
            Some(&session.worktree_path),
        )
        .ok()
        .and_then(|output| match output.status.code() {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        })
    };
    // Every restored session asks this at startup, so a repository with
    // `develop` answers with one Git process.
    let landed = || {
        let on = |base: String| (landed_on(&base) == Some(true)).then_some(base);
        if let Some(chosen) = gwt_git::chosen_base_branch(project_root) {
            return on(format!("origin/{chosen}"));
        }
        let develop = "origin/develop".to_string();
        match landed_on(&develop) {
            Some(landed) => landed.then_some(develop),
            None => {
                let base = gwt_git::integration_base_ref(project_root);
                (base != develop).then(|| on(base)).flatten()
            }
        }
    };
    // Work that was never committed is not on the base, whatever HEAD says
    // (AC-049). gwt's own records are not such work. Without Git's answer the
    // landing stays unproven.
    let clean = || {
        gwt_core::process::run_git_logged(
            &[
                "status",
                "--porcelain",
                "--untracked-files=normal",
                "--",
                ".",
                crate::cli::delivery_paths::BOOKKEEPING_GIT_EXCLUDE,
            ],
            Some(&session.worktree_path),
        )
        .is_ok_and(|output| output.status.success() && output.stdout.is_empty())
    };
    if crate::pm_registry::registered_pm_worktree_authority(
        project_root,
        &session.id,
        &session.worktree_path,
    ) {
        return None;
    }
    let base = landed()?;
    if !clean() || task_without_a_commit_yet(session, &base) {
        return None;
    }
    Some(if placeholder_known_empty {
        "empty_landed_worktree"
    } else {
        "landed_worktree"
    })
}

/// An agent that reads, or that asked before its first change, stands on the
/// base too, and nothing of it has landed (AC-070). Both must hold: the Session
/// still owns the open work of its task, and HEAD is a commit of the base
/// itself, not of a branch that was merged into it.
fn task_without_a_commit_yet(session: &gwt_agent::Session, base: &str) -> bool {
    use crate::cli::execution_state as execution;
    let Some(binding) = session.execution_binding.as_ref() else {
        return false;
    };
    let kind = match binding.owner_kind.as_str() {
        "issue" => execution::ExecutionOwnerKind::Issue,
        "spec" => execution::ExecutionOwnerKind::Spec,
        _ => return false,
    };
    let owner = execution::ExecutionOwnerKey {
        kind,
        number: binding.owner_number,
    };
    let works = execution::current_active_execution_binding_matches(
        &session.worktree_path,
        owner,
        &session.id,
        &binding.identity,
    );
    // Without an answer nothing proves that it has landed.
    if !works.unwrap_or(true) {
        return false;
    }
    let git = |args: &[&str]| {
        gwt_core::process::run_git_logged(args, Some(&session.worktree_path))
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let since = format!("HEAD..refs/remotes/{base}");
    let (Some(head), Some(line)) = (
        git(&["rev-parse", "HEAD"]),
        git(&["rev-list", "--first-parent", "--parents", &since]),
    ) else {
        return false;
    };
    // The oldest newer commit of the base follows HEAD directly.
    line.lines()
        .last()
        .is_none_or(|oldest| oldest.split(' ').nth(1) == Some(head.as_str()))
}

fn restore_row_is_empty(row: &crate::PersistedWindowState, source: &str) -> bool {
    row.session_id.as_deref() == Some(source)
        && row.linked_issue_number.is_none()
        && row.status == WindowProcessStatus::Stopped
        && row
            .dynamic_title_detail
            .as_ref()
            .is_none_or(|detail| detail.trim().is_empty())
}

fn owner_restore_placeholder_known_empty(restore: &OwnerSavedSessionRestore) -> bool {
    let session = &restore.source;
    if session.linked_issue_number.is_some()
        || session.execution_binding.is_some()
        || !matches!(
            session.status,
            gwt_agent::AgentStatus::Idle | gwt_agent::AgentStatus::Stopped
        )
        || session.last_exit_code.is_some_and(|code| code != 0)
        || session.last_exit_signal.is_some()
        || crate::cli::execution_state::diagnose_for_projection(
            &session.worktree_path,
            Some(&session.id),
        )
        .ecr_status
            != crate::cli::execution_state::ExecutionDiagnosisState::Missing
    {
        return false;
    }
    let Ok(registry) = restore.registry.lock() else {
        return false;
    };
    restore.placeholders.iter().any(|expected| {
        registry
            .window(&expected.id)
            .is_some_and(|row| restore_row_is_empty(row, &session.id))
    })
}

const CENSUS_UNCERTAIN: &str = "Machine Agent census is uncertain; wait for its next observation";

/// An automatic restore right after a restart can precede the sampler's next
/// observation of the previous processes. Wait for it inside the launch
/// deadline instead of failing the restore.
fn reserve_after_census<T>(
    automatic: bool,
    current: &AtomicBool,
    mut reserve: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    loop {
        if !current.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Agent restore cancelled",
            ));
        }
        if automatic {
            gwt_core::operation_deadline::ensure_remaining("Agent restore census")?;
        }
        let error = match reserve() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if !automatic
            || error.kind() != std::io::ErrorKind::WouldBlock
            || error.to_string() != CENSUS_UNCERTAIN
        {
            return Err(error);
        }
        let Some(deadline) = gwt_core::operation_deadline::current() else {
            return Err(error);
        };
        let remaining = deadline.saturating_duration_since(gwt_core::operation_deadline::now());
        if remaining.is_zero() {
            return Err(error);
        }
        if !current.load(Ordering::Acquire) {
            continue;
        }
        // Reservation failed before commit and released its locks. Keep the
        // same source/token and deadline while the sampler publishes fresh facts.
        std::thread::sleep(std::time::Duration::from_millis(100).min(remaining));
        gwt_core::operation_deadline::ensure_remaining("Agent restore census")?;
    }
}

/// Member reservations report the registry refusal as text.
fn reserve_member_after_census<T>(
    automatic: bool,
    current: &AtomicBool,
    mut reserve: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    reserve_after_census(automatic, current, || {
        reserve().map_err(|detail| {
            let kind = if detail == CENSUS_UNCERTAIN {
                std::io::ErrorKind::WouldBlock
            } else {
                std::io::ErrorKind::Other
            };
            std::io::Error::new(kind, detail)
        })
    })
    .map_err(|error| error.to_string())
}

/// Why the Monitor row of the restore's window forbids it: no row binds one of
/// its windows to its Session, or the row's startup restore wait no longer
/// matches or ran out (Issue #8938). A restore with no placeholder window, or
/// unreadable prefs, is not refused: this judges only rows it could read.
fn monitor_row_refusal(root: &Path, restore: &OwnerSavedSessionRestore) -> Option<&'static str> {
    if restore.placeholders.is_empty() {
        return None;
    }
    let window_id = |row: &crate::PersistedWindowState| {
        format!("{}::{}", gwt_core::paths::project_scope_hash(root), row.id)
    };
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let Ok(prefs) = crate::load_scheduler_prefs(&path) else {
        return None;
    };
    let issue_of = |prefs| {
        let monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        let issue = restore.placeholders.iter().find_map(|row| {
            let id = window_id(row);
            super::monitor::restored_issue_number(&monitor, &restore.source, &id, row)
        });
        (monitor, issue)
    };
    let (mut monitor, mut issue) = issue_of(prefs);
    let own = |row: &&crate::PersistedWindowState| {
        row.session_id.as_deref() == Some(restore.source.id.as_str())
    };
    if issue.is_none()
        && restore.placeholders.iter().filter(own).any(|row| {
            crate::scheduler::take_back_seat_at_a_limit(root, &window_id(row), row).unwrap_or_else(
                |error| {
                    tracing::warn!(%error, "a seat that waits at a limit was not taken back");
                    false
                },
            )
        })
    {
        let Ok(prefs) = crate::load_scheduler_prefs(&path) else {
            return None;
        };
        (monitor, issue) = issue_of(prefs);
    }
    let Some(issue_number) = issue else {
        return Some("no_monitor_row");
    };
    match crate::scheduler::admit_issue_restore(root, &monitor, issue_number) {
        Ok(admitted) => (!admitted).then_some("restore_wait_ended"),
        Err(error) => {
            // Without the record the restore could lose its row half-way.
            tracing::warn!(%error, issue_number, "restore admission not recorded");
            Some("monitor_unreadable")
        }
    }
}

pub(crate) fn prepare_owner_saved_session_restore(
    root: &Path,
    sessions_dir: &Path,
    restore: &mut OwnerSavedSessionRestore,
    config: &mut gwt_agent::LaunchConfig,
    metadata: &mut OwnerLaunchMetadata,
    current: &AtomicBool,
) -> Result<(), String> {
    let path = sessions_dir.join(format!("{}.toml", restore.source.id));
    let session = gwt_agent::Session::load(&path)
        .map_err(|error| restore.refuse("source_unreadable", error.to_string(), true))?;
    if serde_json::to_value(&session).ok() != serde_json::to_value(&restore.source).ok() {
        return Err(restore.refuse(
            "source_changed",
            "The saved Session changed; retry with the current Session",
            true,
        ));
    }
    if !current.load(Ordering::Acquire) {
        return Err(restore.refuse(
            "cancelled",
            "Restore was cancelled before preparation",
            false,
        ));
    }
    let own_project_dir = gwt_core::paths::gwt_project_dir_for_repo_path(root);
    let is_pm = crate::pm_registry::is_pm_worktree(&session.worktree_path);
    if crate::pm_registry::is_foreign_pm_worktree(&session.worktree_path, &own_project_dir) {
        return Err(restore.refuse(
            "foreign_pm",
            "The saved Session belongs to another project store's PM worktree",
            false,
        ));
    }
    let scope = gwt_core::paths::project_scope_hash(
        session
            .project_state_root
            .as_deref()
            .unwrap_or(&session.worktree_path),
    );
    if !is_pm && scope != gwt_core::paths::project_scope_hash(root) {
        return Err(restore.refuse(
            "foreign_project",
            "The saved Session belongs to another project",
            false,
        ));
    }
    if is_pm
        && !crate::pm_registry::session_is_registered_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(root),
            &session.id,
        )
    {
        mark_restore_source_completed_exact(sessions_dir, &restore.source)?;
        remove_restore_placeholders(root, restore, false)?;
        let error = restore.refuse(
            "unregistered_pm",
            "The saved Session is not the registered PM",
            false,
        );
        restore
            .refusal
            .as_mut()
            .expect("PM refusal")
            .remove_placeholder = true;
        return Err(error);
    }
    if !session.worktree_path.is_dir() {
        return Err(restore.refuse(
            "worktree_missing",
            "The saved Session worktree is no longer a directory",
            false,
        ));
    }
    if restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore {
        if !is_pm && session.interrupted_repeatedly() {
            return Err(restore.refuse(
                "interrupted_repeatedly",
                INTERRUPTED_REPEATEDLY_DETAIL,
                false,
            ));
        }
        if !session.restore_window_on_startup {
            // Issue #6991: an expected exclusion, not a launch failure. A
            // non-Stopped status still passes the GUI's legacy "window was
            // open" check, so retire the source to stop the retry on every
            // startup. Any retained placeholder stays as its diagnostic.
            mark_restore_source_completed_exact(sessions_dir, &restore.source)?;
            return Err(restore.refuse(
                "window_closed",
                "The saved Session is no longer marked for restore",
                false,
            ));
        }
        let placeholder = restore
            .placeholders
            .first()
            .map(|row| format!("{}::{}", gwt_core::paths::project_scope_hash(root), row.id));
        let admission =
            restore_saved_session_work_terminality(&session, root, placeholder.as_deref());
        if admission != RestoreAdmission::Admit
            && admission != RestoreAdmission::RefuseCompletedWork
        {
            let terminal = matches!(admission, RestoreAdmission::RefuseTerminal(_));
            let retire_source = terminal
                || matches!(
                    admission,
                    RestoreAdmission::RefuseRetainedTerminal
                        | RestoreAdmission::RefuseHeld("launch_revoked")
                );
            let reason = match admission {
                RestoreAdmission::RefuseTerminal(reason) => reason.as_str(),
                RestoreAdmission::RefuseRetainedTerminal => "closed_work_diagnostic_retained",
                RestoreAdmission::RefuseCompletedWork => "completed_work_retained",
                RestoreAdmission::RefuseFreshSession => "fresh_session_required",
                RestoreAdmission::RefuseHeld(reason)
                | RestoreAdmission::RefuseUnprovable(reason) => reason,
                RestoreAdmission::Admit => unreachable!(),
            };
            if retire_source {
                mark_restore_source_completed_exact(sessions_dir, &restore.source)?;
            }
            if terminal {
                remove_restore_placeholders(root, restore, false)?;
            }
            let error = restore.refuse(reason, not_started_again(reason), !retire_source);
            restore
                .refusal
                .as_mut()
                .expect("terminal refusal")
                .remove_placeholder = terminal;
            return Err(error);
        }
        if let Some(code) = landed_restore_refusal(
            &session,
            root,
            owner_restore_placeholder_known_empty(restore),
        ) {
            let remove_placeholder = code == "empty_landed_worktree";
            mark_restore_source_completed_exact(sessions_dir, &restore.source)?;
            if remove_placeholder {
                remove_restore_placeholders(root, restore, true)?;
            }
            let error = restore.refuse(code, not_started_again(code), false);
            restore
                .refusal
                .as_mut()
                .expect("landed refusal")
                .remove_placeholder = remove_placeholder;
            return Err(error);
        }
        if admission == RestoreAdmission::RefuseCompletedWork {
            mark_restore_source_completed_exact(sessions_dir, &restore.source)?;
            return Err(restore.refuse(
                "completed_work_retained",
                not_started_again("completed_work_retained"),
                false,
            ));
        }
        let row_refusal = (!is_pm
            && !session.review_dispatch
            && session.launch_route == gwt_agent::LaunchRoute::Autonomous)
            .then(|| monitor_row_refusal(root, restore))
            .flatten();
        if let Some(code) = row_refusal {
            // Issue #7630 AC-5: Issues launched this Session, but no Monitor
            // row binds its window any more, so a restored pane would run
            // unlinked with nobody to look after it. Keep the placeholder (a
            // reversible hold; the user can still resume it by hand) and stop
            // retrying the source on every startup.
            let retryable = code == "monitor_unreadable";
            if !retryable {
                mark_restore_source_completed_exact(sessions_dir, &restore.source)?;
            }
            return Err(restore.refuse(code, not_started_again(code), retryable));
        }
        if session.exact_resume_session_id().is_none() {
            return Err(restore.refuse(
                "no_resume_session",
                "The saved Session has no native conversation handle",
                false,
            ));
        }
    }
    // Issue #8949: seats with an assignment share their worktree. Each one is
    // its own reservation, which the roster opens at most once below.
    if restore.worktree_reserved
        && (is_pm
            || !crate::agent_names::session_holds_waiting_seat(root, sessions_dir, &session.id))
    {
        return Err(restore.refuse(
            "worktree_already_restoring",
            "The saved Session worktree already has a live or pending owner pane",
            true,
        ));
    }
    if is_pm {
        crate::pm_registry::refresh_pm_worktree_for_repo_path(root)
            .map_err(|error| error.to_string())?;
    }
    let member_root = (!crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path)
        && !session.review_dispatch)
        .then_some(root);
    if let Some(member_root) = member_root {
        if restore.source.agent_name.is_none() {
            let previous = restore.source.clone();
            let existing_name = restore
                .placeholders
                .iter()
                .find_map(|row| row.agent_name.clone());
            let name = match existing_name {
                Some(name) => name,
                None => {
                    let mut known: HashSet<_> = restore
                        .registry
                        .lock()
                        .map_err(|error| error.to_string())?
                        .persisted()
                        .windows
                        .iter()
                        .filter_map(|row| row.agent_name.clone())
                        .collect();
                    let prefs_path = crate::scheduler_prefs_path_for_repo_path(root);
                    // Imported members may not yet have a history entry.
                    if let Some(roster) = crate::load_scheduler_prefs(&prefs_path)
                        .map_err(|error| error.to_string())?
                        .agent_roster
                    {
                        known.extend(roster.members.into_iter().map(|member| member.name));
                    }
                    let language = gwt_config::Settings::load()
                        .map(|settings| settings.ai.effective_language())
                        .unwrap_or("en");
                    crate::agent_names::allocate(
                        &crate::agent_names::history_for_prefs(&prefs_path)?,
                        language,
                        &HashSet::new(),
                        &known,
                    )?
                }
            };
            restore.source.agent_name = Some(name);
            if !restore
                .source
                .save_if_unchanged(sessions_dir, &previous)
                .map_err(|error| error.to_string())?
            {
                return Err(restore.refuse(
                    "source_changed",
                    "Session changed during restore naming; retry with the current Session",
                    true,
                ));
            }
        }
        crate::agent_names::adopt_project_member_session(
            member_root,
            sessions_dir,
            &mut restore.source,
        )?;
    }
    // Another contract may not be able to open the conversation itself.
    let conversation = restore.account_switch.as_ref().map_or(
        crate::conversation_move::ConversationMove::Resume,
        |(account_id, _)| {
            crate::conversation_move::conversation_move(
                &restore.source,
                restore.source.agent_id.command(),
                Some(account_id),
                None,
            )
        },
    );
    *config = crate::session_launch::launch_config_to_go_on(&restore.source, &conversation);
    config.automatic_restore = restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore;
    if config.automatic_restore && !restore.source.review_dispatch {
        // Saved Issue links outlive Monitor launches. Re-resolve the owner from
        // the exact saved window; an unprovable owner stays observation-only.
        config.linked_issue_number = if is_pm {
            None
        } else {
            match crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root)) {
                Ok(prefs) => {
                    let monitor =
                        crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
                    restore.placeholders.iter().find_map(|row| {
                        let id =
                            format!("{}::{}", gwt_core::paths::project_scope_hash(root), row.id);
                        super::monitor::restored_issue_number(&monitor, &restore.source, &id, row)
                    })
                }
                Err(error) => {
                    tracing::warn!(%error, "restored Issue owner unavailable; keeping launch unlinked");
                    None
                }
            }
        };
    }
    if let Some((account_id, reason)) = restore.account_switch.as_ref() {
        config.execution_account_id = Some(account_id.clone());
        config.execution_account_switch_reason = Some(*reason);
        if is_pm && config.session_mode == gwt_agent::SessionMode::Resume {
            let prompt = crate::pm_registry::pm_bootstrap_prompt(&config.agent_id);
            config.remove_initial_prompt(prompt);
        }
    } else if restore.origin == gwt_agent::SessionLaunchOrigin::UserRestart {
        config.launch_route = gwt_agent::LaunchRoute::Manual;
    }
    config.predecessor_session_id = Some(restore.source.id.clone());
    if let Some(words) = super::go_on::words_after_the_end_of_gwt(root, restore, config) {
        super::launch::append_first_message(config, words, false);
    }
    let mut agent_name = restore.source.agent_name.clone().or_else(|| {
        restore
            .placeholders
            .iter()
            .filter(|row| {
                matches!(
                    row.status,
                    WindowProcessStatus::Stopped
                        | WindowProcessStatus::Error
                        | WindowProcessStatus::Interrupted
                )
            })
            .find_map(|row| row.agent_name.clone())
    });
    if is_pm {
        let existing = restore.member_reservation.is_some();
        let token = restore
            .member_reservation
            .as_ref()
            .map(|(_, token)| token.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let prepared = reserve_after_census(
            restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore,
            current,
            || {
                crate::agent_registry::reserve_resume_pm_member(
                    root,
                    sessions_dir,
                    &restore.source,
                    &token,
                    restore.worktree_reserved,
                )
            },
        )
        .map_err(|error| error.to_string())?;
        if !existing {
            restore.pm_prior_assignment = prepared.prior_assignment;
        }
        let member = prepared.member;
        let assignment = member.assignment.as_ref().expect("PM restore reservation");
        config
            .env_vars
            .insert("GWT_AGENT_MEMBER_ID".into(), member.agent_member_id.clone());
        config.env_vars.insert(
            "GWT_AGENT_RESERVATION_ID".into(),
            assignment.reservation_id.clone(),
        );
        config.env_vars.insert(
            "GWT_PM_PROFILE_REVISION".into(),
            assignment
                .pm_profile_revision
                .clone()
                .expect("PM restore profile"),
        );
        agent_name = Some(member.name);
        restore.member_reservation = Some((member.agent_member_id, token));
    } else if let Some(member_root) = member_root {
        let token = uuid::Uuid::new_v4().to_string();
        let spec_number = config.linked_issue_number.and_then(|number| {
            crate::scheduler_worker::cached_agent_member_spec_owner(root, number)
        });
        let member = reserve_member_after_census(
            restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore,
            current,
            || {
                crate::agent_names::reserve_project_member_for_session(
                    member_root,
                    sessions_dir,
                    &token,
                    config.linked_issue_number,
                    spec_number,
                    &restore.source,
                )
            },
        )?;
        let reservation = member
            .assignment
            .as_ref()
            .expect("reserved restore assignment")
            .reservation_id
            .clone();
        config
            .env_vars
            .insert("GWT_AGENT_MEMBER_ID".into(), member.agent_member_id.clone());
        config
            .env_vars
            .insert("GWT_AGENT_RESERVATION_ID".into(), reservation.clone());
        agent_name = Some(member.name);
        restore.member_reservation = Some((member.agent_member_id, reservation));
    }
    metadata.inherited_agent_name = agent_name;
    let state_root = restore.source.project_state_root.as_deref().unwrap_or(root);
    metadata.workspace_resume_context = Some(workspace_resume_context_for_work_item(
        state_root,
        Some(&restore.source.branch),
        &restore.source.worktree_path,
    ));
    Ok(())
}

pub struct UnsettledGenesisLaunch {
    pub active: ActiveAgentSession,
    pub genesis: MaterializedGenesisLaunch,
    pub reason: &'static str,
    /// What refused the spawn, without the cleanup that is still open.
    pub refusal: String,
}

pub struct InstallAgentLaunchInput {
    pub auto_resume_source_session_id: Option<String>,
    pub auto_resume_source_snapshot: Option<gwt_agent::Session>,
    pub current: Arc<AtomicBool>,
    pub failure_session: Option<(ActiveAgentSession, gwt_agent::Session)>,
    /// Set only at the actual OS child-spawn call; cleanup never clears it.
    pub physical_spawn_started: bool,
    pub failed_launch: Option<Box<PreparedAgentLaunchSuccess>>,
    pub had_window: bool,
    pub is_continue_work: bool,
    pub issue_link_cache_dir: PathBuf,
    pub launch_feedback_context: Option<LaunchFeedbackContext>,
    pub live_pm_session_ids: HashSet<String>,
    pub materializer_id: String,
    pub origin: gwt_agent::SessionLaunchOrigin,
    pub pending_continue_work: Option<PendingContinueWork>,
    pub pending_fresh_execution: Option<PendingFreshExecutionLaunch>,
    pub pending_pm_project_root: Option<PathBuf>,
    pub project_root: PathBuf,
    pub removed_genesis_session: Option<gwt_agent::SessionExecutionIdentity>,
    /// A refused spawn whose first generation is still to be taken back.
    pub unsettled_genesis: Option<Box<UnsettledGenesisLaunch>>,
    pub sessions_dir: PathBuf,
    pub stage_id: u64,
    pub tab_id: String,
    pub window_id: String,
    pub workspace_resume_context: Option<WorkspaceResumeContext>,
    pub incarnation: u64,
}

/// Who asks this computer for a place.
fn monitor_admission_scope<'a>(
    feedback: &'a LaunchFeedbackContext,
    project_root: &'a Path,
    origin: gwt_agent::SessionLaunchOrigin,
) -> crate::machine_agent_admission::AdmissionScope<'a> {
    let root = (feedback.scheduler_project_root.as_deref()).unwrap_or(project_root);
    // Only launch routes with a deferral path may turn an Auto refusal
    // into a retry without spending an attempt.
    let can_wait = (feedback.scheduler_review_dispatch
        && origin == gwt_agent::SessionLaunchOrigin::Launch)
        || (feedback.scheduler_launch_binding_issue_number().is_some()
            && feedback.scheduler_delivery_id.is_some()
            && feedback.scheduler_autonomous_handoff.is_none());
    crate::machine_agent_admission::AdmissionScope::Monitor {
        unattended: can_wait
            && crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
                .is_ok_and(|prefs| prefs.autonomous_mode),
        review: feedback.scheduler_review_dispatch.then_some(root),
    }
}

/// Why this computer has no place for a review now. Its folder is a whole
/// checkout, made only to be removed when the check at its start refuses it.
/// That check still decides: another start can come first.
pub(super) fn review_hold_before_its_folder(
    feedback: Option<&LaunchFeedbackContext>,
    project_root: &Path,
    sessions_dir: &Path,
    origin: gwt_agent::SessionLaunchOrigin,
) -> Option<String> {
    let feedback = feedback.filter(|feedback| {
        feedback.scheduler_review_dispatch
            && feedback.scheduler_issue_number.is_some()
            && origin == gwt_agent::SessionLaunchOrigin::Launch
    })?;
    crate::machine_agent_admission::with_admission(
        sessions_dir,
        monitor_admission_scope(feedback, project_root, origin),
        || Ok(()),
    )
    .err()
    .filter(|error| crate::machine_agent_admission::is_capacity_hold(error))
}

fn is_autonomous_review_source(source: &gwt_agent::Session) -> bool {
    source.review_dispatch && source.launch_route == gwt_agent::LaunchRoute::Autonomous
}

pub struct PreparedAgentLaunchSuccess {
    pub project_root: PathBuf,
    pub active_session: ActiveAgentSession,
    pub pane: Pane,
    pub incarnation: u64,
    pub initial_prompt_file: Option<Arc<tempfile::TempPath>>,
    pub capability_token: Option<String>,
    pub member_reservation: Option<String>,
    pub pending_fresh_execution: Option<PendingFreshExecutionLaunch>,
    pub pending_continue_work: Option<PendingContinueWork>,
    pub workspace_projection_updated: bool,
    pub pm_registration: Option<(
        PathBuf,
        Option<crate::pm_registry::PmRegistration>,
        crate::BackendEvent,
    )>,
    pub cached_session: Option<gwt_agent::Session>,
    pub session_snapshot: Option<gwt_agent::Session>,
    pub predecessor_session_id: Option<String>,
    pub materialized_genesis: Option<MaterializedGenesisLaunch>,
}

pub fn install_agent_launch(
    input: &mut InstallAgentLaunchInput,
    launch: AgentLaunchCompletion,
    pty_gate_launch_parts: impl Fn() -> Result<(PathBuf, Vec<String>), String>,
) -> Result<PreparedAgentLaunchSuccess, String> {
    let (
        process_launch,
        session_id,
        branch_name,
        display_name,
        worktree_path,
        agent_id,
        linked_issue_number,
        base_branch,
        runtime_target,
        session_mode,
        had_prepared_execution,
        runtime_context,
    ) = launch;
    let AgentLaunchRuntimeContext {
        agent_project_root,
        predecessor_session_id,
        expected_execution_identity,
        active_launch_handshake,
    } = runtime_context;
    let mut handshake =
        ActiveLaunchHandshakeCleanup::new(input.sessions_dir.clone(), active_launch_handshake);
    if let Some((context, handoff)) = input.launch_feedback_context.as_ref().and_then(|context| {
        context
            .scheduler_autonomous_handoff
            .as_ref()
            .map(|handoff| (context, handoff))
    }) {
        let root = context
            .scheduler_project_root
            .as_deref()
            .ok_or("answered handoff target Project State is unavailable")?;
        let session =
            gwt_agent::Session::load(&input.sessions_dir.join(format!("{session_id}.toml")))
                .map_err(|error| {
                    format!("answered handoff target Session is unavailable: {error}")
                })?;
        if session.id != session_id || session.agent_id != agent_id {
            return Err("answered handoff target Session changed before provider spawn".into());
        }
        let target = autonomous_handoff_delivery_target_for_session(
            &session,
            handoff.issue_number,
            &input.window_id,
            context.scheduler_delivery_id.as_deref(),
            &input.materializer_id,
        )?;
        if !crate::bind_autonomous_handoff_delivery_target_from_prefs(
            &crate::scheduler_prefs_path_for_repo_path(root),
            &handoff.handoff_id,
            &handoff.session_id,
            handoff.attempt,
            &target,
        )
        .map_err(|error| format!("failed to bind answered handoff target: {error}"))?
        {
            return Err("answered handoff target no longer matches its durable attempt".into());
        }
    }
    let capability_token = process_launch
        .env
        .get(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV)
        .cloned();
    let agent_port = process_launch
        .env
        .get(gwt_agent::GWT_HOOK_FORWARD_URL_ENV)
        .and_then(|url| crate::seat_host::url_port(url));
    let member_reservation = process_launch.env.get("GWT_AGENT_RESERVATION_ID").cloned();
    let readiness_nonce = process_launch
        .env
        .get(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV)
        .cloned();
    let pending_fresh_execution = if input.is_continue_work {
        None
    } else if let Some(nonce) = readiness_nonce.as_deref() {
        if !had_prepared_execution && session_mode != gwt_agent::SessionMode::Normal {
            return Err("a resume launch cannot carry fresh execution readiness".into());
        }
        match pending_fresh_execution_launch_from_session(
            &input.sessions_dir,
            &session_id,
            &worktree_path,
            &agent_project_root,
            linked_issue_number,
            base_branch.clone(),
            input.workspace_resume_context.clone(),
            input.launch_feedback_context.clone(),
            nonce,
            &agent_id,
        ) {
            Ok(pending) => Some(pending),
            Err(error) => {
                let rollback = rollback_materialized_fresh_execution_launch(
                    &input.sessions_dir,
                    &session_id,
                    &worktree_path,
                    "fresh launch readiness reconstruction failed",
                    &agent_id,
                );
                return Err(match rollback {
                    Ok(()) => format!("fresh linked-owner launch readiness could not be recovered: {error}"),
                    Err(rollback) => format!("fresh linked-owner launch readiness could not be recovered: {error}; candidate rollback requires reconciliation: {rollback}"),
                });
            }
        }
    } else {
        None
    };
    input.pending_fresh_execution = pending_fresh_execution.clone();
    let is_fresh = pending_fresh_execution.is_some();
    let genesis = if (had_prepared_execution || session_mode == gwt_agent::SessionMode::Normal)
        && !input.is_continue_work
        && !is_fresh
    {
        materialized_genesis_launch_from_session(
            &input.sessions_dir,
            &session_id,
            &worktree_path,
            &input.project_root,
            &branch_name,
            linked_issue_number,
            &agent_id,
        )
        .map_err(|error| {
            format!("materialized genesis launch authority could not be authenticated: {error}")
        })?
    } else {
        None
    };
    if let Some(expected) = expected_execution_identity.as_ref() {
        let current = gwt_agent::Session::load(
            &input
                .sessions_dir
                .join(format!("{}.toml", expected.session_id)),
        )
        .ok()
        .and_then(|session| gwt_agent::SessionExecutionIdentity::from_session(&session).ok())
        .flatten();
        if current.as_ref() != Some(expected) {
            return Err("bound launch Session identity changed before PTY spawn".into());
        }
    }
    let canonical_owner = expected_execution_identity
        .as_ref()
        .map(|expected| {
            let binding = &expected.execution_binding;
            let kind = match binding.owner_kind.as_str() {
                "spec" => crate::cli::execution_state::ExecutionOwnerKind::Spec,
                "issue" => crate::cli::execution_state::ExecutionOwnerKind::Issue,
                _ => return Err("bound launch owner kind is not canonical".to_string()),
            };
            Ok(crate::cli::execution_state::ExecutionOwnerKey {
                kind,
                number: binding.owner_number,
            })
        })
        .transpose()?
        .or_else(|| genesis.as_ref().map(|genesis| genesis.owner));
    let active = ActiveAgentSession {
        window_id: input.window_id.clone(),
        session_id: session_id.clone(),
        agent_id: agent_id.command().to_string(),
        branch_name,
        display_name,
        worktree_path: worktree_path.clone(),
        agent_project_root,
        runtime_target,
        tab_id: input.tab_id.clone(),
    };
    input.had_window.then_some(()).ok_or_else(|| {
        let Some(genesis) = genesis.as_ref() else {
            return "Window not found".to_string();
        };
        match rollback_worker_genesis(
            &input.sessions_dir,
            &input.project_root,
            &active,
            genesis,
            "genesis launch window disappeared before PTY spawn",
            &mut input.removed_genesis_session,
        ) {
            Ok(()) => "Window not found; genesis authority was terminalized".to_string(),
            Err(error) => format!(
                "Window not found; failed genesis terminalization retained exact evidence for retry: {error}"
            ),
        }
    })?;
    // Manual Prepared retry needs the actual pre-child snapshot for exact
    // provisional retirement; fresh diagnostic publication remains excluded.
    let manual_prepared = input
        .pending_fresh_execution
        .as_ref()
        .is_some_and(|pending| pending.request.principal_id == "gwt-host-manual-launch");
    let failure_snapshot = |session: gwt_agent::Session| {
        (!input.is_continue_work
            && (!is_fresh || manual_prepared)
            && genesis.is_none()
            && session.id == session_id
            && session.agent_id == agent_id
            && session.branch == active.branch_name
            && same_worktree_path(&session.worktree_path, &worktree_path)
            && expected_execution_identity.as_ref().is_none_or(|expected| {
                gwt_agent::SessionExecutionIdentity::from_session(&session)
                    .ok()
                    .flatten()
                    .as_ref()
                    == Some(expected)
            }))
        .then(|| (active.clone(), session))
    };
    // Cancellation still needs the actual materialized, pre-child Session to
    // retire its captured provisional runtime under the existing exact CAS.
    input.failure_session =
        gwt_agent::Session::load(&input.sessions_dir.join(format!("{session_id}.toml")))
            .ok()
            .and_then(failure_snapshot);
    if !input.current.load(Ordering::Acquire) {
        if let Some(genesis) = genesis.as_ref() {
            rollback_worker_genesis(
                &input.sessions_dir,
                &input.project_root,
                &active,
                genesis,
                "launch window closed before PTY spawn",
                &mut input.removed_genesis_session,
            )?;
        }
        return Err("launch window closed before PTY spawn".into());
    }
    match gwt_agent::update_session_with_wait(
        &input.sessions_dir,
        &session_id,
        std::time::Duration::from_secs(2),
        |session| {
            session.restore_window_on_startup = true;
            session.updated_at = gwt_core::timestamp::UtcTimestamp::now();
            session.launch_origin = input.origin;
            session.restore_source_session_id = input.auto_resume_source_session_id.clone();
            if let Some(source) = input
                .auto_resume_source_snapshot
                .as_ref()
                .filter(|source| source.id == session.id)
            {
                session.carried_on_from = source.carries_on();
            }
            Ok(())
        },
    ) {
        Ok(session) => input.failure_session = failure_snapshot(session),
        Err(error) => {
            tracing::warn!(%session_id, %error, "failed to persist launched Session window metadata");
        }
    }
    let pm_root = input.pending_pm_project_root.clone().or_else(|| {
        let source = input.auto_resume_source_session_id.as_ref()?;
        let prefs = crate::pm_registry::load_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&input.project_root),
        )
        .ok()?;
        (prefs.registration?.session_id == *source).then(|| input.project_root.clone())
    });
    let automatic_review_restore = pm_root.is_none()
        && input.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore
        && input
            .auto_resume_source_snapshot
            .as_ref()
            .is_some_and(is_autonomous_review_source);
    let retire_restore_source = || {
        if let Some(source) = input.auto_resume_source_session_id.as_ref() {
            retire_restore_source_after_launch(
                &input.sessions_dir,
                source,
                input.auto_resume_source_snapshot.as_ref(),
                &session_id,
            )?;
        }
        Ok::<(), String>(())
    };
    if !automatic_review_restore {
        retire_restore_source()?;
    }
    emit_agent_launch_stage(
        input.stage_id,
        "resolve_binary",
        &format!("wizard launch {}", process_launch.command),
    );
    emit_agent_launch_stage(
        input.stage_id,
        "prepare_env",
        &format!("worktree={}", worktree_path.display()),
    );
    emit_agent_launch_stage(
        input.stage_id,
        "spawn_pty",
        &launch_argv_summary(&process_launch.args),
    );
    // Bootstrap a standard grid; the mounted terminal sends UpdateTerminalGrid.
    let (cols, rows) = (80, 24);
    let initial_prompt_file = process_launch.initial_prompt_file;
    let spawn_config = gwt_terminal::pty::SpawnConfig {
        command: process_launch.command,
        args: process_launch.args,
        cols,
        rows,
        env: process_launch.env,
        remove_env: process_launch.remove_env,
        cwd: process_launch.cwd,
    };
    let spawn_config = gwt_terminal::pty::PtySpawn {
        config: spawn_config,
        seat_host: crate::seat_host::launch_for_agent(
            &session_id,
            gwt_core::paths::project_scope_hash(&input.project_root).as_str(),
            agent_port,
        ),
    };
    let incarnation = input.incarnation;
    let monitor_feedback = input
        .launch_feedback_context
        .as_ref()
        .filter(|feedback| pm_root.is_none() && feedback.scheduler_issue_number.is_some());
    let spawn_attempted = std::cell::Cell::new(false);
    let delivery = input
        .launch_feedback_context
        .as_ref()
        .and_then(|f| f.scheduler_delivery_id.as_deref());
    let on_attempt = || {
        spawn_attempted.set(true);
        if let Some(id) = delivery {
            crate::launch_trace::send(id, &session_id);
        }
    };
    let spawn_pane = || {
        if automatic_review_restore {
            // A capacity hold leaves the exact saved source eligible for restore.
            retire_restore_source()?;
        }
        if let Some(expected) = expected_execution_identity.as_ref() {
            crate::project_runtime::spawn_bound_pane_with_attempt_observer(
                &input.window_id,
                spawn_config,
                process_launch.resource_policy,
                pty_gate_launch_parts()?,
                incarnation,
                expected,
                &mut handshake,
                on_attempt,
            )
        } else {
            let policy_gate = process_launch
                .resource_policy
                .map(|policy| {
                    pty_gate_launch_parts().map(|(program, args)| (policy, program, args))
                })
                .transpose()?;
            crate::project_runtime::spawn_unbound_pane_with_attempt_observer(
                &input.window_id,
                spawn_config,
                policy_gate,
                incarnation,
                Some((&input.sessions_dir, &session_id)),
                monitor_feedback.is_some() || automatic_review_restore,
                on_attempt,
            )
        }
    };
    // This function already runs on a blocking worker. Keep the file guard
    // entirely within the physical spawn, never across a GUI event handoff.
    let phase = super::launch::LaunchPhaseTimer::start("pty_spawn");
    use crate::machine_agent_admission::AdmissionScope;
    let spawn = if automatic_review_restore {
        crate::machine_agent_admission::with_admission(
            &input.sessions_dir,
            AdmissionScope::AutomaticReviewRestore,
            spawn_pane,
        )
    } else if let Some(feedback) = monitor_feedback {
        crate::machine_agent_admission::with_admission(
            &input.sessions_dir,
            monitor_admission_scope(feedback, &input.project_root, input.origin),
            spawn_pane,
        )
    } else {
        spawn_pane()
    };
    if let Some(id) = delivery {
        crate::launch_trace::mark(
            id,
            &session_id,
            "pty_spawn",
            if spawn.is_ok() {
                "started"
            } else if spawn_attempted.get() {
                "failed"
            } else {
                "not_attempted"
            },
        );
    }
    input.physical_spawn_started |= spawn_attempted.get();
    let pane = match spawn {
        Ok(pane) => pane,
        Err(error) => {
            // The timing line only says that this phase was cut short.
            tracing::info!(target: "gwt.launch.timing", phase = "pty_spawn",
                session_id = %session_id, attempted = spawn_attempted.get(), reason = %error,
                "Issues owner launch refused");
            if handshake.child_started() {
                if let Some(context) = input.launch_feedback_context.as_mut() {
                    context.scheduler_autonomous_submit_started =
                        context.scheduler_autonomous_handoff.is_some();
                }
                handshake.retain_for_reconciliation();
            }
            return Err(if let Some(genesis) = genesis.as_ref() {
                let reason = "genesis PTY spawn failed before launch readiness";
                match rollback_worker_genesis(
                    &input.sessions_dir,
                    &input.project_root,
                    &active,
                    genesis,
                    reason,
                    &mut input.removed_genesis_session,
                ) {
                    Ok(()) => error,
                    Err(rollback) => {
                        let detail = format!("{error}; failed genesis recovery retained exact evidence for retry: {rollback}");
                        input.unsettled_genesis = Some(Box::new(UnsettledGenesisLaunch {
                            active: active.clone(),
                            genesis: genesis.clone(),
                            reason,
                            refusal: error,
                        }));
                        detail
                    }
                }
            } else {
                error
            });
        }
    };
    phase.finish();
    input.failed_launch = Some(Box::new(PreparedAgentLaunchSuccess {
        project_root: input.project_root.clone(),
        active_session: active.clone(),
        pane,
        incarnation,
        initial_prompt_file: initial_prompt_file.clone(),
        capability_token: capability_token.clone(),
        member_reservation: member_reservation.clone(),
        pending_fresh_execution: pending_fresh_execution.clone(),
        pending_continue_work: input.pending_continue_work.clone(),
        workspace_projection_updated: false,
        pm_registration: None,
        cached_session: None,
        session_snapshot: gwt_agent::Session::load(
            &input.sessions_dir.join(format!("{session_id}.toml")),
        )
        .ok()
        .or_else(|| {
            input
                .failure_session
                .as_ref()
                .map(|(_, snapshot)| snapshot.clone())
        }),
        predecessor_session_id: predecessor_session_id.clone(),
        materialized_genesis: genesis.clone(),
    }));
    let pane = &input
        .failed_launch
        .as_ref()
        .expect("captured physical candidate")
        .pane;
    if let Some(context) = input.launch_feedback_context.as_mut() {
        context.scheduler_autonomous_submit_started =
            context.scheduler_autonomous_handoff.is_some();
    }
    if let Err(error) = handshake.finish() {
        if !crate::session_finalizer::kill_and_reap(&pane.shared_pty(), &input.window_id)
            .map_err(|cleanup| format!("{error}; exact child reap failed: {cleanup}"))?
        {
            return Err(format!("{error}; exact child exit remains unconfirmed"));
        }
        return Err(error);
    }
    let pm_registration = pm_root.and_then(|root| {
        let candidate = crate::pm_registry::PmRegistration {
            session_id: session_id.clone(),
            agent_id: agent_id.command().to_string(),
            worktree_path: worktree_path.to_string_lossy().into_owned(),
            created_at: Some(gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()),
            consecutive_crashes: 0,
            next_not_before: None,
        };
        let registration = crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&root),
            candidate,
            |existing| {
                input.live_pm_session_ids.contains(&existing.session_id)
                    || gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path(
                        &input.sessions_dir,
                        &existing.session_id,
                    ))
                    .ok()
                    .and_then(|runtime| runtime.child_pid.zip(runtime.child_started_at))
                    .is_some_and(|(pid, started_at)| {
                        crate::process::host_process_start_time(pid) == Some(started_at)
                    })
            },
        )
        .map(|(prefs, outcome)| {
            if let crate::pm_registry::PmRegisterOutcome::ReplacedStale { previous } = outcome {
                if previous.session_id != session_id {
                    mark_auto_resume_source_completed(&input.sessions_dir, &previous.session_id);
                }
            }
            let status = super::pm_delivery::pm_status_from_launch_prefs(
                &input.sessions_dir,
                &root,
                &prefs,
                prefs.registration.as_ref(),
            );
            (prefs.registration, status)
        })
        .map_err(|error| {
            tracing::warn!(%error, "failed to write PM registration after launch");
        })
        .ok()?;
        Some((root, registration.0, registration.1))
    });
    emit_agent_launch_stage(input.stage_id, "ready", "PTY handoff complete");
    if !is_fresh {
        let linkage = match linked_issue_number {
            Some(number) => record_issue_branch_link_with_cache_dir(
                &worktree_path,
                &active.branch_name,
                number,
                &input.issue_link_cache_dir,
            ),
            // An automatic restore drops the Issue because nothing proves its
            // authority, not because the branch stopped belonging to it. The PM
            // must keep no past branch link (pm-agent AC-6890-1).
            None if input.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore
                && !crate::pm_registry::is_canonical_pm_worktree(&worktree_path) =>
            {
                Ok(())
            }
            None => clear_issue_branch_link_with_cache_dir(
                &worktree_path,
                &active.branch_name,
                &input.issue_link_cache_dir,
            ),
        };
        if let Err(error) = linkage {
            tracing::warn!(%error, "issue branch linkage update skipped after agent launch");
        }
    }
    let projection = if !input.is_continue_work && !is_fresh {
        if let Some(base) = base_branch.as_deref() {
            save_start_work_workspace_projection(
                &input.project_root,
                &active,
                base,
                linked_issue_number,
                canonical_owner,
                input.workspace_resume_context.as_ref(),
                None,
            )
            .map(|()| true)
        } else if let Some(context) = input.workspace_resume_context.as_ref() {
            save_resumed_workspace_projection(
                &input.project_root,
                &active,
                None,
                linked_issue_number,
                canonical_owner,
                context,
                None,
            )
            .map(|()| true)
        } else if let Some(genesis) = genesis.as_ref() {
            // An Issue-linked NEW session can start on an existing branch.
            save_workspace_launch_projection(
                &input.project_root,
                &active,
                None,
                linked_issue_number,
                Some(genesis.owner),
                None,
                WorkspaceLaunchProjectionKind::StartWork,
                None,
            )
            .map(|()| true)
        } else {
            Ok(false)
        }
    } else {
        Ok(false)
    };
    let workspace_projection_updated = match projection {
        Ok(updated) if updated || genesis.is_none() => updated,
        result => {
            let detail = result
                .err()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "genesis launch did not publish its Work projection".into());
            if !crate::session_finalizer::kill_and_reap(&pane.shared_pty(), &input.window_id)
                .map_err(|cleanup| format!("{detail}; exact child reap failed: {cleanup}"))?
            {
                return Err(format!("{detail}; exact child exit remains unconfirmed"));
            }
            return Err(if let Some(genesis) = genesis.as_ref() {
                match rollback_worker_genesis(&input.sessions_dir, &input.project_root, &active, genesis,
                    "genesis Work publication failed before launch readiness", &mut input.removed_genesis_session) {
                    Ok(()) => detail,
                    Err(error) => format!("{detail}; failed genesis recovery retained exact evidence for retry: {error}"),
                }
            } else {
                detail
            });
        }
    };
    if let Some(genesis) = genesis.as_ref() {
        #[cfg(any(test, feature = "test-gh-guard"))]
        super::agent_frontend::run_owner_genesis_receipt_cleanup_test_hook(
            &input.project_root,
            &genesis.session_id,
        );
        if let Err(error) = clear_durable_launch_recovery(&input.sessions_dir, &genesis.session_id)
        {
            if !crate::session_finalizer::kill_and_reap(&pane.shared_pty(), &input.window_id)
                .map_err(|cleanup| format!("{error}; exact child reap failed: {cleanup}"))?
            {
                return Err(format!("{error}; exact child exit remains unconfirmed"));
            }
            let rollback = rollback_worker_genesis(
                &input.sessions_dir,
                &input.project_root,
                &active,
                genesis,
                "genesis recovery receipt could not be settled",
                &mut input.removed_genesis_session,
            );
            tracing::warn!(%error, ?rollback, "genesis launch readiness could not be committed");
            return Err("The agent launch could not be confirmed. Cleanup was attempted. Open Logs and review the launch error before launching again.".into());
        }
    }
    let cached_session = if durable_launch_recovery_exists(&input.sessions_dir, &session_id)
        .map_err(|error| {
            tracing::warn!(session_id, error_kind = ?error.kind(), %error,
                "launch recovery probe failed");
            "The previous launch could not be checked. Launch is paused. Open Logs and review the launch error before launching again.".to_string()
        })? {
        None
    } else {
        gwt_agent::Session::load_and_migrate(&input.sessions_dir.join(format!("{session_id}.toml")))
            .ok()
    };
    let session_snapshot = cached_session.clone().or_else(|| {
        gwt_agent::Session::load(&input.sessions_dir.join(format!("{session_id}.toml"))).ok()
    });
    Ok(PreparedAgentLaunchSuccess {
        project_root: input.project_root.clone(),
        active_session: active,
        pane: input
            .failed_launch
            .take()
            .expect("successful physical candidate")
            .pane,
        incarnation,
        initial_prompt_file,
        capability_token,
        member_reservation,
        pending_fresh_execution,
        pending_continue_work: input.pending_continue_work.clone(),
        workspace_projection_updated,
        pm_registration,
        cached_session,
        session_snapshot,
        predecessor_session_id,
        materialized_genesis: genesis,
    })
}

pub fn emit_agent_launch_stage(spawn_id: u64, stage: &str, detail: &str) {
    tracing::info!(
        target: "gwt.process.summary",
        kind = "agent",
        spawn_id = spawn_id,
        stage = stage,
        detail = detail,
        "agent launch stage",
    );
    // Also push a synthetic line into the hub so the agent tab shows the
    // stage banner in real time (the summary event alone lives in
    // canonical log + Logs window only).
    let hub = gwt_core::process_console::global();
    let label = format!("[{stage}] {detail}");
    hub.push(
        gwt_core::process_console::ProcessLine::new(
            gwt_core::process_console::ProcessKind::AgentBootstrap,
            spawn_id,
            gwt_core::process_console::ProcessStream::Stdout,
            label,
        )
        .with_part(gwt_core::process_console::ProcessLinePart::Note),
    );
}

pub fn launch_argv_summary(args: &[String]) -> String {
    format!("argc={}", args.len())
}

pub fn record_issue_branch_link_with_cache_dir(
    repo_path: &Path,
    branch_name: &str,
    issue_number: u64,
    cache_dir: &Path,
) -> Result<(), String> {
    update_issue_branch_link_with_cache_dir(repo_path, branch_name, Some(issue_number), cache_dir)
}

pub fn clear_issue_branch_link_with_cache_dir(
    repo_path: &Path,
    branch_name: &str,
    cache_dir: &Path,
) -> Result<(), String> {
    update_issue_branch_link_with_cache_dir(repo_path, branch_name, None, cache_dir)
}

pub fn update_issue_branch_link_with_cache_dir(
    repo_path: &Path,
    branch_name: &str,
    issue_number: Option<u64>,
    cache_dir: &Path,
) -> Result<(), String> {
    let branch_name = branch_name.trim();
    if branch_name.is_empty() {
        return Ok(());
    }
    let Some(repo_hash) = crate::index_worker::detect_repo_hash(repo_path) else {
        return Err("repository hash is unavailable for issue linkage".to_string());
    };
    let path = cache_dir
        .join("issue-links")
        .join(format!("{}.json", repo_hash.as_str()));
    // Two launches record their own branch in this one file. Without the lock
    // the later write would put back the map it read before the earlier one.
    let _lock = lock_issue_branch_links(&path)
        .map_err(|error| format!("failed to lock issue linkage store: {error}"))?;

    let mut store = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<IssueBranchLinkStore>(&bytes)
            .map_err(|error| format!("failed to parse issue linkage store: {error}"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            IssueBranchLinkStore::default()
        }
        Err(error) => return Err(format!("failed to read issue linkage store: {error}")),
    };
    match issue_number {
        Some(issue_number) => {
            store.branches.insert(branch_name.to_string(), issue_number);
        }
        None => {
            if store.branches.remove(branch_name).is_none() {
                return Ok(());
            }
        }
    }

    let bytes = serde_json::to_vec_pretty(&store)
        .map_err(|error| format!("failed to serialize issue linkage store: {error}"))?;
    gwt_github::cache::write_atomic(&path, &bytes)
        .map_err(|error| format!("failed to write issue linkage store: {error}"))
}

fn lock_issue_branch_links(store: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = store.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(store.with_extension("lock"))?;
    gwt_core::operation_deadline::lock_exclusive(&lock)?;
    Ok(lock)
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct IssueBranchLinkStore {
    #[serde(default)]
    pub branches: HashMap<String, u64>,
}

pub fn mark_auto_resume_source_completed(sessions_dir: &Path, session_id: &str) {
    let _ = gwt_agent::update_session_with_wait(
        sessions_dir,
        session_id,
        std::time::Duration::from_secs(2),
        |session| {
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.restore_window_on_startup = false;
            Ok(())
        },
    );
}

pub fn autonomous_handoff_delivery_target_for_session(
    session: &gwt_agent::Session,
    issue_number: u64,
    window_id: &str,
    delivery_id: Option<&str>,
    materializer_id: &str,
) -> Result<crate::autonomous_handoff::AutonomousHandoffDeliveryTarget, String> {
    if session.linked_issue_number != Some(issue_number) {
        return Err(format!(
            "answered handoff target Session {} is not linked to Issue #{issue_number}",
            session.id
        ));
    }
    let native_session_id = session
        .exact_resume_session_id()
        .filter(|identity| !identity.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "answered handoff target Session {} has no exact native identity",
                session.id
            )
        })?;
    let repo_hash = session
        .repo_hash
        .clone()
        .filter(|hash| !hash.is_empty())
        .ok_or_else(|| {
            format!(
                "answered handoff target Session {} has no repository identity",
                session.id
            )
        })?;
    let project_state_root = crate::validated_project_state_root_for_session_recovery(session)
        .map_err(|error| {
            format!(
                "answered handoff target Session {} has invalid Project State identity: {error}",
                session.id
            )
        })?;
    let materializer_pid = std::process::id();
    let materializer_started_at = crate::process::host_process_start_time(materializer_pid)
        .ok_or_else(|| {
            "answered handoff materializer process identity is unavailable".to_string()
        })?;
    Ok(crate::autonomous_handoff::AutonomousHandoffDeliveryTarget {
        gwt_session_id: session.id.clone(),
        native_session_id: native_session_id.to_string(),
        provider: session.agent_id.to_string(),
        issue_number,
        repo_hash,
        project_state_root: project_state_root.to_string_lossy().into_owned(),
        window_id: window_id.to_string(),
        materializer_id: materializer_id.to_string(),
        materializer_pid,
        materializer_started_at,
        delivery_id: delivery_id.map(str::to_string),
    })
}

/// Issue #6096: top-level prefs keys that only record observations (control
/// receipt dedupe, scan heartbeat/driver). Launch admission, capacity and the
/// update drain never read them, yet the daemon rewrites them every few
/// seconds, so a metadata fence over them kept every prepared launch stale.
const SCHEDULER_PREFS_OBSERVATIONAL_KEYS: [&str; 4] = [
    "last_control_receipt",
    "last_scan_at",
    "last_scan_driver",
    // Claim readback evidence; never an arbitration input.
    "claim_diagnostics",
];

/// Issue #6096: per-record fields that every scan re-stamps without a
/// lifecycle change. `closure_records[].generation` advances on each
/// same-state re-observation; state and revision floor still fence.
const SCHEDULER_PREFS_OBSERVATIONAL_RECORD_FIELDS: [(&str, &str); 2] = [
    ("closure_records", "generation"),
    ("autonomous_records", "last_heartbeat"),
];

/// Content digest of Issues prefs bytes that ignores observation-only
/// churn. `open_pr_observations` keeps only each Issue's non-null `hold`
/// (launch admission reads the hold; `observed_at` only orders merges).
/// Unparsable bytes hash raw so any byte change still invalidates.
pub fn scheduler_prefs_content_digest(bytes: &[u8]) -> [u8; 32] {
    scheduler_prefs_digests(bytes).0
}

/// The content digest plus per top-level key digests of the admission
/// projection. The key digests only name, in diagnostics, which keys a stale
/// launch saw rewritten; the content digest is derived from them in one pass.
fn scheduler_prefs_digests(
    bytes: &[u8],
) -> ([u8; 32], std::collections::BTreeMap<String, [u8; 32]>) {
    use sha2::{Digest as _, Sha256};
    let mut hasher = Sha256::new();
    let mut keys = std::collections::BTreeMap::new();
    match scheduler_prefs_admission_map(bytes) {
        Some(map) => {
            hasher.update(b"json:");
            for (key, value) in map {
                let digest: [u8; 32] =
                    Sha256::digest(serde_json::to_vec(&value).unwrap_or_default()).into();
                hasher.update(serde_json::to_vec(&key).unwrap_or_default());
                hasher.update(digest);
                keys.insert(key, digest);
            }
        }
        None => {
            hasher.update(b"raw:");
            hasher.update(bytes);
        }
    }
    (hasher.finalize().into(), keys)
}

/// The prefs object without observation-only churn, or `None` when the bytes
/// are not a JSON object.
fn scheduler_prefs_admission_map(
    bytes: &[u8],
) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(serde_json::Value::Object(mut map)) => {
            for key in SCHEDULER_PREFS_OBSERVATIONAL_KEYS {
                map.remove(key);
            }
            for (key, field) in SCHEDULER_PREFS_OBSERVATIONAL_RECORD_FIELDS {
                if let Some(serde_json::Value::Array(records)) = map.get_mut(key) {
                    for record in records.iter_mut() {
                        if let serde_json::Value::Object(record) = record {
                            record.remove(field);
                        }
                    }
                }
            }
            if let Some(serde_json::Value::Object(reclaim)) = map.get_mut("generation_reclaim") {
                reclaim.remove("recorded_at");
            }
            match map.remove("open_pr_observations") {
                Some(serde_json::Value::Object(observations)) => {
                    let holds = observations
                        .into_iter()
                        .filter_map(|(issue, observation)| {
                            observation
                                .get("hold")
                                .filter(|hold| !hold.is_null())
                                .cloned()
                                .map(|hold| (issue, hold))
                        })
                        .collect::<serde_json::Map<_, _>>();
                    if !holds.is_empty() {
                        map.insert(
                            "open_pr_observations".to_string(),
                            serde_json::Value::Object(holds),
                        );
                    }
                }
                Some(other) => {
                    map.insert("open_pr_observations".to_string(), other);
                }
                None => {}
            }
            Some(map)
        }
        _ => None,
    }
}

/// Freshness fence for Issues prefs consumed by launch preparation.
/// Metadata is read before the content, so an unchanged metadata pair always
/// still describes the digested bytes; a metadata change falls back to the
/// content digest so observation-only rewrites keep prepared facts current.
/// Shared roster/core changes use their existing settings revision because
/// those values are deliberately absent from the project execution mirror.
/// An Active source without a mirror still retains that shared revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerPrefsStamp {
    metadata: Option<(u64, std::time::SystemTime)>,
    agent_settings_revision: Option<u64>,
    content: Option<[u8; 32]>,
    keys: std::collections::BTreeMap<String, [u8; 32]>,
}

impl SchedulerPrefsStamp {
    pub fn read(path: &Path) -> std::io::Result<Option<Self>> {
        let agent_settings_revision = crate::agent_registry::active_settings_revision(path)?;
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => Some((metadata.len(), metadata.modified()?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let (content, keys) = match std::fs::read(path) {
            Ok(bytes) => {
                let (content, keys) = scheduler_prefs_digests(&bytes);
                (Some(content), keys)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (None, Default::default())
            }
            Err(error) => return Err(error),
        };
        if content.is_none() && agent_settings_revision.is_none() {
            return Ok(None);
        }
        Ok(Some(Self {
            metadata: if content.is_some() { metadata } else { None },
            agent_settings_revision,
            content,
            keys,
        }))
    }

    /// Issue #6096 diagnostics: the admission-relevant top-level keys whose
    /// content differs between `expected` and the current file.
    pub fn changed_keys(expected: Option<&Self>, path: &Path) -> Vec<String> {
        let expected_settings_revision = expected.and_then(|stamp| stamp.agent_settings_revision);
        let current = std::fs::read(path)
            .map(|bytes| scheduler_prefs_digests(&bytes).1)
            .unwrap_or_default();
        let empty = std::collections::BTreeMap::new();
        let expected = expected.map_or(&empty, |stamp| &stamp.keys);
        let mut changed = expected
            .keys()
            .chain(current.keys())
            .filter(|key| expected.get(*key) != current.get(*key))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        if !crate::agent_registry::active_settings_revision(path)
            .is_ok_and(|current| current == expected_settings_revision)
        {
            changed.insert("agent_registry_revision".to_string());
        }
        changed.into_iter().collect()
    }

    /// True when the project content and shared settings remain current.
    /// Unchanged project metadata needs no project-content read.
    pub fn matches_current(expected: Option<&Self>, path: &Path) -> bool {
        let settings_revision = match crate::agent_registry::active_settings_revision(path) {
            Ok(revision) => revision,
            Err(_) => return false,
        };
        let metadata = std::fs::metadata(path);
        let Some(expected) = expected else {
            return settings_revision.is_none()
                && matches!(
                    metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound
                );
        };
        if settings_revision != expected.agent_settings_revision {
            return false;
        }
        let unchanged_metadata = match metadata {
            Ok(metadata) => {
                expected.content.is_some()
                    && metadata
                        .modified()
                        .is_ok_and(|modified| Some((metadata.len(), modified)) == expected.metadata)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                expected.content.is_none()
            }
            Err(_) => false,
        };
        unchanged_metadata
            || match std::fs::read(path) {
                Ok(bytes) => Some(scheduler_prefs_content_digest(&bytes)) == expected.content,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    expected.content.is_none()
                }
                Err(_) => false,
            }
    }
}

pub fn workspace_projection_owner_title(
    project_root: &Path,
    branch_name: Option<&str>,
) -> gwt_core::error::Result<Option<String>> {
    let Some(branch_name) = branch_name
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
    else {
        return Ok(None);
    };
    let Some(projection) = gwt_core::workspace_projection::load_workspace_projection(project_root)?
    else {
        return Ok(None);
    };
    let projection_branch = projection
        .git_details
        .as_ref()
        .and_then(|details| details.branch.as_deref())
        .map(str::trim);
    if projection_branch != Some(branch_name) {
        return Ok(None);
    }
    Ok(projection
        .owner
        .map(|owner| owner.trim().to_string())
        .filter(|owner| !owner.is_empty()))
}

pub fn agent_launch_purpose_title(
    project_root: &Path,
    linked_issue_number: Option<u64>,
    branch_name: Option<&str>,
    issue_link_cache_dir: &Path,
) -> gwt_core::error::Result<Option<String>> {
    let issue_title = linked_issue_number
        .and_then(|issue_number| issue_title_from_cache(project_root, issue_number))
        .or_else(|| {
            linked_issue_number_for_branch(project_root, branch_name, issue_link_cache_dir)
                .and_then(|issue_number| issue_title_from_cache(project_root, issue_number))
        });
    match issue_title {
        Some(title) => Ok(Some(title)),
        None => workspace_projection_owner_title(project_root, branch_name),
    }
}

pub fn issue_title_from_cache(project_root: &Path, issue_number: u64) -> Option<String> {
    // #3426: use the canonical workspace-home-aware cache resolution (with the
    // detached fallback) so managed roots read the same cache as execution
    // owner-kind detection and title sync.
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    crate::issue_cache::load_issue_title_from_cache(&cache_root, issue_number)
}

fn linked_issue_number_for_branch(
    project_root: &Path,
    branch_name: Option<&str>,
    issue_link_cache_dir: &Path,
) -> Option<u64> {
    let branch_name = branch_name?.trim();
    if branch_name.is_empty() {
        return None;
    }
    let repo_hash = crate::index_worker::detect_repo_hash(project_root)?;
    let path = issue_link_cache_dir
        .join("issue-links")
        .join(format!("{}.json", repo_hash.as_str()));
    let bytes = std::fs::read(path).ok()?;
    let store = serde_json::from_slice::<IssueBranchLinkStore>(&bytes).ok()?;
    store.branches.get(branch_name).copied()
}

#[derive(Debug, Clone)]
pub struct SchedulerSpawnAdmissionInput {
    pub project_root: PathBuf,
    pub host_project_roots: Vec<PathBuf>,
    pub issue_number: u64,
    pub target_branch: String,
    pub issue_link_cache_dir: PathBuf,
}

pub const SCHEDULER_SPAWN_ADMISSION_STALE: &str =
    "Issues spawn admission changed; prepare the launch again";

/// 21 seconds between retries allow at most three preparations in any minute.
pub const MONITOR_STALE_RETRY_SECS: u64 = 21;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SchedulerAdmissionFileVersion {
    Metadata(Option<(std::time::SystemTime, u64)>),
    /// Issue #6096: Issues prefs are fenced by admission-relevant
    /// content, because the daemon rewrites observation-only keys every few
    /// seconds on every host project.
    SchedulerPrefs(Option<SchedulerPrefsStamp>),
    /// Issue #6096: the safety projection of a prefs file. Another host
    /// project's prefs only feed the host-wide update drain hold, so its scans,
    /// claims and launches must not invalidate this admission. The target
    /// project's projection adds the launched Issue's PR hold, so both stay
    /// strict fences after a decision re-evaluation stops fencing the rest.
    PrefsFence {
        issue_number: Option<u64>,
        digest: Option<[u8; 32]>,
    },
    /// Issue #6096: cached Issue evidence. A cache sync rewrites every entry
    /// with a fresh `generation` token; only the evidence content fences.
    IssueCache(Option<[u8; 32]>),
}

/// How a dependency fences a prepared admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchedulerAdmissionDependencyRole {
    /// Any change refuses the admission and needs a fresh preparation.
    Strict,
    /// The target project's prefs: a change asks the worker to re-evaluate
    /// the admission decision instead of restarting the whole launch.
    TargetPrefs,
    /// The shared machine capacity sample, rewritten every few seconds.
    /// A change is compared by the slot limit it grants, not its bytes.
    Capacity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SchedulerAdmissionFileStamp {
    path: PathBuf,
    role: SchedulerAdmissionDependencyRole,
    version: SchedulerAdmissionFileVersion,
}

pub fn scheduler_prefs_fence_digest(
    path: &Path,
    issue_number: Option<u64>,
) -> std::io::Result<Option<[u8; 32]>> {
    use sha2::{Digest as _, Sha256};
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut hasher = Sha256::new();
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(map)) => {
            hasher.update(b"drain:");
            hasher.update(
                serde_json::to_vec(map.get("update_drain").unwrap_or(&serde_json::Value::Null))
                    .unwrap_or_default(),
            );
            if let Some(issue_number) = issue_number {
                let hold = map
                    .get("open_pr_observations")
                    .and_then(|observations| observations.get(issue_number.to_string()))
                    .and_then(|observation| observation.get("hold"))
                    .unwrap_or(&serde_json::Value::Null);
                hasher.update(b"hold:");
                hasher.update(serde_json::to_vec(hold).unwrap_or_default());
                // Freeze this Issue's selected member across a queued refresh.
                // A delivery pin survives consumption of the future reservation.
                let pinned = map
                    .get("pending_launch_deliveries")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|entries| {
                        entries.iter().find(|entry| {
                            entry
                                .get("issue_number")
                                .and_then(serde_json::Value::as_u64)
                                == Some(issue_number)
                        })
                    })
                    .and_then(|entry| entry.get("agent_member_id"))
                    .filter(|id| id.is_string());
                let planned = map
                    .get("agent_issue_schedule")
                    .and_then(|schedule| schedule.get("reservations"))
                    .and_then(serde_json::Value::as_array)
                    .and_then(|entries| {
                        entries.iter().find(|entry| {
                            entry
                                .get("issue_number")
                                .and_then(serde_json::Value::as_u64)
                                == Some(issue_number)
                        })
                    });
                let member = match pinned {
                    Some(member) => serde_json::json!({"member":member,"host":crate::process::current_hostname()}),
                    None => planned.map(|entry| serde_json::json!({"member":entry.get("agent_member_id"),"host":entry.get("host_id")})).unwrap_or(serde_json::Value::Null),
                };
                hasher.update(b"member:");
                hasher.update(serde_json::to_vec(&member).unwrap_or_default());
            }
        }
        // Unparsable bytes fail closed: any byte change invalidates.
        _ => {
            hasher.update(b"raw:");
            hasher.update(&bytes);
        }
    }
    Ok(Some(hasher.finalize().into()))
}

fn issue_cache_evidence_digest(path: &Path) -> std::io::Result<Option<[u8; 32]>> {
    use sha2::{Digest as _, Sha256};
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut hasher = Sha256::new();
    let meta = path.file_name().is_some_and(|name| name == "meta.json");
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(mut map)) if meta => {
            map.remove("generation");
            hasher.update(b"meta:");
            hasher.update(serde_json::to_vec(&serde_json::Value::Object(map)).unwrap_or_default());
        }
        _ => {
            hasher.update(b"raw:");
            hasher.update(&bytes);
        }
    }
    Ok(Some(hasher.finalize().into()))
}

impl SchedulerAdmissionFileStamp {
    fn read_issue_cache(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            role: SchedulerAdmissionDependencyRole::Strict,
            version: SchedulerAdmissionFileVersion::IssueCache(issue_cache_evidence_digest(path)?),
        })
    }

    fn read_prefs_fence(path: &Path, issue_number: Option<u64>) -> std::io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            role: SchedulerAdmissionDependencyRole::Strict,
            version: SchedulerAdmissionFileVersion::PrefsFence {
                issue_number,
                digest: scheduler_prefs_fence_digest(path, issue_number)?,
            },
        })
    }

    fn read_with_role(
        path: &Path,
        role: SchedulerAdmissionDependencyRole,
    ) -> std::io::Result<Self> {
        let version = if is_scheduler_prefs_path(path)
            && role == SchedulerAdmissionDependencyRole::TargetPrefs
        {
            SchedulerAdmissionFileVersion::SchedulerPrefs(SchedulerPrefsStamp::read(path)?)
        } else {
            SchedulerAdmissionFileVersion::Metadata(match std::fs::metadata(path) {
                Ok(metadata) => Some((metadata.modified()?, metadata.len())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            })
        };
        Ok(Self {
            path: path.to_path_buf(),
            role,
            version,
        })
    }

    pub(super) fn is_current(&self) -> bool {
        match &self.version {
            SchedulerAdmissionFileVersion::SchedulerPrefs(expected) => {
                SchedulerPrefsStamp::matches_current(expected.as_ref(), &self.path)
            }
            SchedulerAdmissionFileVersion::PrefsFence {
                issue_number,
                digest,
            } => scheduler_prefs_fence_digest(&self.path, *issue_number)
                .is_ok_and(|current| current == *digest),
            SchedulerAdmissionFileVersion::IssueCache(expected) => {
                issue_cache_evidence_digest(&self.path).is_ok_and(|current| current == *expected)
            }
            SchedulerAdmissionFileVersion::Metadata(_) => {
                Self::read_with_role(&self.path, self.role).is_ok_and(|current| current == *self)
            }
        }
    }
}

/// Issue #6096: the outcome the GUI spawn admission derives from a prepared
/// Monitor state. A re-evaluation that reaches the same outcome keeps the
/// prepared launch, however often unrelated prefs records were rewritten.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchedulerSpawnAdmissionDecision {
    update_drain: bool,
    source_exclusion: Option<String>,
    dependency_exclusion: Option<String>,
    wait_in_force: bool,
    monitor_pane: bool,
    implementation_capacity: bool,
    review_capacity: bool,
}

impl SchedulerSpawnAdmissionDecision {
    fn evaluate(monitor: &crate::SchedulerState, issue_number: u64) -> Self {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        Self {
            update_drain: monitor.update_drain().is_some(),
            source_exclusion: monitor.launch_source_exclusion(issue_number),
            dependency_exclusion: monitor.launch_dependency_exclusion(issue_number),
            wait_in_force: monitor
                .autonomous_wait(issue_number)
                .is_some_and(|wait| crate::scheduler::wait_declaration_in_force(wait, &now)),
            monitor_pane: monitor.has_monitor_pane_for_issue(issue_number),
            implementation_capacity: monitor.has_capacity_for_monitor_spawn(issue_number, false),
            review_capacity: monitor.has_capacity_for_monitor_spawn(issue_number, true),
        }
    }
}

fn is_scheduler_prefs_path(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "issue-monitor.json")
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|parent| parent == "project-state")
}

#[derive(Debug, Clone)]
pub struct PreparedSchedulerSpawnAdmission {
    pub project_root: PathBuf,
    pub issue_number: u64,
    pub monitor: crate::SchedulerState,
    pub host_started_at: Option<u64>,
    pub purpose_title: Option<String>,
    host_project_roots: std::collections::BTreeSet<PathBuf>,
    dependencies: Vec<SchedulerAdmissionFileStamp>,
    capacity_expires_at: Option<u64>,
    /// Slot limit granted by the capacity sample this admission evaluated.
    capacity_limit: usize,
    decision: SchedulerSpawnAdmissionDecision,
    /// Issue #6096: set once the worker re-evaluated this admission and
    /// reached the original decision. The target prefs then stop fencing it:
    /// a busy project rewrites them faster than any host can re-evaluate.
    decision_revalidated: bool,
}

impl PreparedSchedulerSpawnAdmission {
    fn dependencies_with_role(
        &self,
        role: SchedulerAdmissionDependencyRole,
    ) -> impl Iterator<Item = &SchedulerAdmissionFileStamp> {
        self.dependencies
            .iter()
            .filter(move |dependency| dependency.role == role)
    }

    /// True while a worker re-evaluation can keep this launch: the host set and
    /// every strict source (update manifest/payload, machine policy, other
    /// projects' update drains, Issue cache evidence) are unchanged. Target
    /// prefs and capacity churn are decided by the re-evaluation itself.
    pub fn can_revalidate(&self, host_project_roots: &[PathBuf]) -> bool {
        self.host_project_roots == host_project_roots.iter().cloned().collect()
            && self
                .dependencies_with_role(SchedulerAdmissionDependencyRole::Strict)
                .all(SchedulerAdmissionFileStamp::is_current)
    }

    /// Issue #6096: a capacity resample keeps the admission while the slot
    /// limit it grants is not lower. Only an unchanged, unexpired sample is
    /// trusted without re-deriving that limit.
    fn capacity_admits(&self) -> bool {
        let sample_current = self.capacity_expires_at.is_none_or(|expires| {
            gwt_core::timestamp::UtcTimestamp::now().timestamp()
                < i64::try_from(expires).unwrap_or(i64::MAX)
        }) && self
            .dependencies_with_role(SchedulerAdmissionDependencyRole::Capacity)
            .all(SchedulerAdmissionFileStamp::is_current);
        sample_current
            || self.monitor.project_capacity_limit_now(&self.project_root) >= self.capacity_limit
    }

    /// Metadata checks preserve worker admission when another project or the
    /// shared machine observation changes before the GUI creates its pane.
    pub fn is_current(&self, host_project_roots: &[PathBuf]) -> bool {
        self.can_revalidate(host_project_roots)
            && (self.decision_revalidated
                || self
                    .dependencies_with_role(SchedulerAdmissionDependencyRole::TargetPrefs)
                    .all(SchedulerAdmissionFileStamp::is_current))
            && self.capacity_admits()
    }

    /// Re-evaluate changed observations once, retaining all strict source fences.
    pub fn revalidate_if_needed(
        &mut self,
        input: &SchedulerSpawnAdmissionInput,
    ) -> Result<(), String> {
        if !self.is_current(&input.host_project_roots) {
            *self = input.refresh(self)?;
            if !self.is_current(&input.host_project_roots) {
                return Err(SCHEDULER_SPAWN_ADMISSION_STALE.into());
            }
        }
        Ok(())
    }
}

impl SchedulerSpawnAdmissionInput {
    pub fn prepare(&self) -> Result<PreparedSchedulerSpawnAdmission, String> {
        self.prepare_with_identity(None)
    }

    pub fn refresh(
        &self,
        previous: &PreparedSchedulerSpawnAdmission,
    ) -> Result<PreparedSchedulerSpawnAdmission, String> {
        let mut refreshed = self.prepare_with_identity(Some(previous))?;
        // Keep the original source/policy fence across the queued refresh too.
        // Issue #6096: the target prefs and capacity sample may have moved
        // while this ran; the launch survives only if the decision did not.
        if !previous.can_revalidate(&self.host_project_roots)
            || refreshed.decision != previous.decision
        {
            return Err(SCHEDULER_SPAWN_ADMISSION_STALE.to_string());
        }
        refreshed.decision_revalidated = true;
        Ok(refreshed)
    }

    fn prepare_with_identity(
        &self,
        previous: Option<&PreparedSchedulerSpawnAdmission>,
    ) -> Result<PreparedSchedulerSpawnAdmission, String> {
        let mut phase_started = std::time::Instant::now();
        let mut paths = self
            .host_project_roots
            .iter()
            .chain(std::iter::once(&self.project_root))
            .map(|root| crate::scheduler_prefs_path_for_repo_path(root))
            .collect::<std::collections::BTreeSet<_>>();
        paths.insert(gwt_core::paths::gwt_home().join("machine-state/agent-capacity.json"));
        paths.insert(crate::machine_agent_settings::path());
        let pending_manifest = gwt_core::update::pending_update_manifest_path();
        paths.insert(pending_manifest.clone());
        // Manifest admission also depends on its payload's existence. Resolve
        // that path on the worker, even if the staged payload is not present yet.
        if let Some(manifest) = std::fs::read(&pending_manifest).ok().and_then(|bytes| {
            serde_json::from_slice::<gwt_core::update::PendingUpdateManifest>(&bytes).ok()
        }) {
            let payload_path = match manifest.payload {
                gwt_core::update::PreparedPayload::PortableBinary { path }
                | gwt_core::update::PreparedPayload::Installer { path, .. } => path,
            };
            paths.insert(payload_path);
        }
        let target_prefs = crate::scheduler_prefs_path_for_repo_path(&self.project_root);
        let capacity_path = gwt_core::paths::gwt_home().join("machine-state/agent-capacity.json");
        let mut dependencies = paths
            .iter()
            .flat_map(|path| {
                if *path == target_prefs {
                    vec![
                        SchedulerAdmissionFileStamp::read_with_role(
                            path,
                            SchedulerAdmissionDependencyRole::TargetPrefs,
                        ),
                        SchedulerAdmissionFileStamp::read_prefs_fence(
                            path,
                            Some(self.issue_number),
                        ),
                    ]
                } else if is_scheduler_prefs_path(path) {
                    // Another project: unreadable settings hold nothing here.
                    SchedulerAdmissionFileStamp::read_prefs_fence(path, None)
                        .ok()
                        .map(Ok)
                        .into_iter()
                        .collect()
                } else if *path == capacity_path {
                    vec![SchedulerAdmissionFileStamp::read_with_role(
                        path,
                        SchedulerAdmissionDependencyRole::Capacity,
                    )]
                } else {
                    vec![SchedulerAdmissionFileStamp::read_with_role(
                        path,
                        SchedulerAdmissionDependencyRole::Strict,
                    )]
                }
            })
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|error| format!("{}{error}", crate::scheduler::ADMISSION_READ_REFUSAL))?;
        tracing::info!(
            target: "gwt.launch.timing",
            phase = "monitor_admission_metadata",
            elapsed_ms = phase_started.elapsed().as_secs_f64() * 1000.0,
            thread = "worker",
            "Issues launch phase"
        );
        phase_started = std::time::Instant::now();
        let hold = prepare_host_update_drain_launch_hold(&self.host_project_roots)?;
        tracing::info!(
            target: "gwt.launch.timing",
            phase = "monitor_host_drain",
            elapsed_ms = phase_started.elapsed().as_secs_f64() * 1000.0,
            thread = "worker",
            "Issues launch phase"
        );
        phase_started = std::time::Instant::now();
        if let Some(hold) = hold {
            return Err(hold);
        }
        let monitor = prepare_scheduler_spawn_capacity(
            &self.project_root,
            self.issue_number,
            &mut dependencies,
        )?;
        tracing::info!(
            target: "gwt.launch.timing",
            phase = "monitor_shared_capacity",
            elapsed_ms = phase_started.elapsed().as_secs_f64() * 1000.0,
            thread = "worker",
            "Issues launch phase"
        );
        let capacity = monitor
            .agent_status_at(&gwt_core::timestamp::UtcTimestamp::now().to_rfc3339())
            .agent_capacity;
        let capacity_expires_at = capacity.is_fresh().then_some(capacity.expires_at).flatten();
        let capacity_limit = monitor.effective_max_active_agents();
        let decision = SchedulerSpawnAdmissionDecision::evaluate(&monitor, self.issue_number);
        // Preparation is read-only: adoption and stale results must not consume
        // a member. The final materializer reserves after its admission fences.
        let purpose_title = if let Some(previous) = previous {
            previous.purpose_title.clone()
        } else {
            agent_launch_purpose_title(
                &self.project_root,
                Some(self.issue_number),
                Some(&self.target_branch),
                &self.issue_link_cache_dir,
            )
            .map_err(|error| error.to_string())?
        };
        // The GUI checks is_current before applying this result and again at
        // pane creation. Keep stale observations available for a narrow refresh
        // instead of discarding their already prepared identity and launch facts.
        Ok(PreparedSchedulerSpawnAdmission {
            project_root: self.project_root.clone(),
            issue_number: self.issue_number,
            monitor,
            host_started_at: crate::process::host_process_start_time(std::process::id()),
            purpose_title,
            host_project_roots: self.host_project_roots.iter().cloned().collect(),
            dependencies,
            capacity_expires_at,
            capacity_limit,
            decision,
            decision_revalidated: false,
        })
    }
}

/// What a start of `issue_number` would read now, without starting anything.
pub(crate) fn scheduler_start_facts(
    project_root: &Path,
    issue_number: u64,
) -> Result<crate::SchedulerState, String> {
    prepare_scheduler_spawn_capacity(project_root, issue_number, &mut Vec::new())
}

pub(super) fn prepare_scheduler_spawn_capacity(
    project_root: &Path,
    issue_number: u64,
    dependencies: &mut Vec<SchedulerAdmissionFileStamp>,
) -> Result<crate::SchedulerState, String> {
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))
            .map_err(|error| format!("{}{error}", crate::scheduler::CAPACITY_READ_REFUSAL))?;
    let dependency_roots = monitor_dependency_roots(&prefs, issue_number);
    let mut monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
    crate::scheduler_worker::bind_scheduler_source_repository(&mut monitor, project_root);
    if let Some(cache_root) = crate::issue_cache::issue_cache_root_for_repo_path(project_root) {
        let issues =
            crate::scheduler_worker::load_cached_scheduler_dependency_candidates_with_roots(
                &cache_root,
                dependency_roots,
                |number| {
                    let source = cache_root.join(number.to_string());
                    for path in [source.join("meta.json"), source.join("body.md")] {
                        dependencies.push(
                            SchedulerAdmissionFileStamp::read_issue_cache(&path).map_err(
                                |error| {
                                    format!("{}{error}", crate::scheduler::ADMISSION_READ_REFUSAL)
                                },
                            )?,
                        );
                    }
                    // Cache::load_entry hydrates only metadata-declared comments.
                    // Stamp missing declarations too: their later arrival changes
                    // SPEC readiness and the composed dependency source.
                    if let Some(meta) =
                        std::fs::read(source.join("meta.json"))
                            .ok()
                            .and_then(|bytes| {
                                serde_json::from_slice::<gwt_github::CacheMeta>(&bytes).ok()
                            })
                    {
                        for id in meta.comment_ids {
                            let path = source.join("comments").join(format!("{id}.md"));
                            dependencies.push(
                                SchedulerAdmissionFileStamp::read_issue_cache(&path).map_err(
                                    |error| {
                                        format!(
                                            "{}{error}",
                                            crate::scheduler::ADMISSION_READ_REFUSAL
                                        )
                                    },
                                )?,
                            );
                        }
                    }
                    Ok(())
                },
            )?;
        monitor.observe_dependency_candidates(&issues);
        if let Some(issue) = issues
            .into_iter()
            .find(|issue| issue.number == issue_number)
        {
            monitor.record_candidate(issue);
        }
    }
    monitor.refresh_agent_capacity(project_root);
    Ok(monitor)
}

fn monitor_dependency_roots(prefs: &crate::SchedulerPrefs, issue_number: u64) -> Vec<u64> {
    let mut roots = vec![issue_number];
    if let Some(condition) = prefs
        .saved_switch_resume(issue_number)
        .and_then(|intent| intent.resume_condition.as_ref())
    {
        roots.extend_from_slice(&condition.blocker_numbers);
    }
    roots
}

pub fn prepare_host_update_drain_launch_hold(
    project_roots: &[PathBuf],
) -> Result<Option<String>, String> {
    let pending = gwt_core::update::load_pending_update_manifest().filter(|manifest| {
        gwt_core::update::pending_version_is_newer(&manifest.version, env!("CARGO_PKG_VERSION"))
    });
    let mut hold = None;
    for project_root in project_roots {
        let prefs = match crate::scheduler::load_scheduler_prefs_for_running_version(
            &crate::scheduler_prefs_path_for_repo_path(project_root),
        ) {
            Ok(prefs) => prefs,
            // One project's broken settings must not stop the other projects.
            Err(error) => {
                tracing::warn!(project_root = %project_root.display(), %error,
                    "host update_drain check skipped a project whose settings cannot be read");
                continue;
            }
        };
        if let Some(drain) = prefs.effective_update_drain().filter(|drain| {
            pending
                .as_ref()
                .is_some_and(|manifest| manifest.version == drain.version)
        }) {
            hold.get_or_insert_with(|| {
                let release = if drain.reason == crate::SchedulerUpdateDrainReason::Auto {
                    format!(
                        "release.update.defer {{\"version\":\"{}\"}} (host-wide)",
                        drain.version
                    )
                } else {
                    format!(
                        "{} in {}",
                        crate::UPDATE_DRAIN_RELEASE_OPERATION,
                        project_root.display()
                    )
                };
                format!(
                    "{}{} in {} since {} holds new agent launches; {}",
                    crate::scheduler::UPDATE_DRAIN_REFUSAL,
                    drain.version,
                    project_root.display(),
                    drain.since,
                    release,
                )
            });
        }
    }
    Ok(hold)
}

#[cfg(any(test, feature = "test-gh-guard"))]
thread_local! { static LOCAL_SCHEDULER_FALLBACK_COMMITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(any(test, feature = "test-gh-guard"))]
pub fn reset_local_scheduler_fallback_commit_count() {
    LOCAL_SCHEDULER_FALLBACK_COMMITS.set(0);
}
#[cfg(any(test, feature = "test-gh-guard"))]
pub fn local_scheduler_fallback_commit_count() -> usize {
    LOCAL_SCHEDULER_FALLBACK_COMMITS.get()
}
pub fn local_scheduler_fallback_projection_timeout() -> std::time::Duration {
    #[cfg(any(test, feature = "test-gh-guard"))]
    if let Some(timeout) =
        gwt_core::env::var_os("GWT_TEST_ISSUE_MONITOR_FALLBACK_PROJECTION_TIMEOUT_MS")
            .and_then(|value| value.to_string_lossy().parse::<u64>().ok())
            .filter(|timeout| *timeout <= 60_000)
    {
        return std::time::Duration::from_millis(timeout);
    }
    // Functional launch tests share the fallback commit's allowance for native
    // Git/fsync latency. Explicit budget tests keep the override above.
    std::time::Duration::from_secs(if cfg!(any(test, feature = "test-gh-guard")) {
        10
    } else {
        1
    })
}

#[derive(Debug, Clone)]
pub struct SchedulerLaunchClaimInput {
    pub project_root: PathBuf,
    pub issue_number: u64,
    pub delivery_id: String,
    pub materializer_window_id: String,
    pub materializer_id: String,
    pub materializer_pid: u32,
    pub fallback_timeout: std::time::Duration,
    pub snapshot: Option<crate::SchedulerWindowSnapshot>,
    pub snapshot_tabs: std::collections::BTreeSet<String>,
}

struct SchedulerClaimSources {
    issues: Vec<crate::SchedulerIssue>,
    saved_operation: Option<String>,
}

impl SchedulerLaunchClaimInput {
    pub fn claim(
        &self,
    ) -> Result<bool, crate::runtime_daemon_events::SchedulerControlPublishError> {
        self.claim_with_publishers(
            |snapshot, tabs| {
                crate::daemon_publisher::publish_scheduler_window_snapshot(
                    &self.project_root,
                    snapshot,
                    tabs,
                )
            },
            |payload| {
                let payload = crate::runtime_daemon_events::scheduler_payload(
                    "control",
                    payload,
                    self.materializer_pid,
                );
                crate::daemon_publisher::publish_scheduler_control(&self.project_root, payload)
            },
        )
    }

    /// Claim from a launch-preparation worker. The worker is off the GUI
    /// event loop, so it waits for the daemon's serialized prefs commit
    /// instead of the 200ms GUI budget: a busy daemon scan otherwise turns
    /// every claim into an uncertain outcome and the launch never creates a
    /// window (Issue #6096).
    pub fn claim_from_worker(
        &self,
    ) -> Result<bool, crate::runtime_daemon_events::SchedulerControlPublishError> {
        self.claim_with_publishers(
            |snapshot, tabs| {
                crate::daemon_publisher::publish_scheduler_window_snapshot_with_timeout(
                    &self.project_root,
                    snapshot,
                    tabs,
                    crate::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET.resolve(),
                )
            },
            |payload| {
                let payload = crate::runtime_daemon_events::scheduler_payload(
                    "control",
                    payload,
                    self.materializer_pid,
                );
                crate::daemon_publisher::publish_durable_scheduler_control(
                    &self.project_root,
                    payload,
                )
            },
        )
    }

    /// Reuse an exact durable reservation after checking it against the latest
    /// prefs and this retry's current canvas. Re-publishing an unchanged claim
    /// would invalidate other launches preparing against the same prefs file.
    pub fn claim_or_reuse(
        &self,
    ) -> Result<bool, crate::runtime_daemon_events::SchedulerControlPublishError> {
        let claim_span = tracing::info_span!(target: "gwt.launch.timing", "issue_monitor_claim",
            issue_number = self.issue_number, delivery_id = %self.delivery_id,
            window_id = %self.materializer_window_id);
        let _claim_span = claim_span.enter();
        let phase = super::launch::LaunchPhaseTimer::start("claim");
        let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(
            &self.project_root,
        ))
        .map_err(|error| {
            crate::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(format!(
                "launch delivery capacity read failed: {error}"
            ))
        })?;
        if self.matches_durable_claim(&prefs) {
            let sources = self.claim_sources(&prefs)?;
            if self.preflight_claim(
                prefs,
                crate::process::host_process_start_time(self.materializer_pid),
                &sources,
            ) {
                phase.finish();
                return Ok(true);
            }
            if sources.saved_operation.is_some() {
                return Err(self.saved_dependency_hold(
                    "current dependency evidence does not allow materialization",
                ));
            }
        }
        let result = self.claim_from_worker();
        if result.is_ok() {
            phase.finish();
        }
        result
    }

    fn matches_durable_claim(&self, prefs: &crate::SchedulerPrefs) -> bool {
        prefs.pending_launch_deliveries.iter().any(|delivery| {
            delivery.issue_number == self.issue_number
                && delivery.delivery_id == self.delivery_id
                && delivery.materializer_id.as_deref() == Some(self.materializer_id.as_str())
                && delivery.materializer_pid == Some(self.materializer_pid)
                && delivery.materializer_window_id.as_deref()
                    == Some(self.materializer_window_id.as_str())
        })
    }

    fn observe_windows(&self, monitor: &mut crate::SchedulerState, host_started_at: Option<u64>) {
        if let Some(snapshot) = self.snapshot.as_ref() {
            if let Some(started) = host_started_at {
                monitor.record_window_snapshot_from_host(
                    snapshot.clone(),
                    self.materializer_pid,
                    started,
                    self.snapshot_tabs.clone(),
                );
            } else {
                monitor
                    .record_window_snapshot_for_tabs(snapshot.clone(), self.snapshot_tabs.clone());
            }
        }
    }

    #[cfg(any(test, feature = "test-gh-guard"))]
    #[doc(hidden)]
    pub fn test_preflight_claim(
        &self,
        prefs: crate::SchedulerPrefs,
        host_started_at: Option<u64>,
    ) -> bool {
        self.claim_sources(&prefs)
            .is_ok_and(|sources| self.preflight_claim(prefs, host_started_at, &sources))
    }

    fn preflight_claim(
        &self,
        prefs: crate::SchedulerPrefs,
        host_started_at: Option<u64>,
        sources: &SchedulerClaimSources,
    ) -> bool {
        if !self.claim_sources_current(sources) {
            return false;
        }
        let mut preflight =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        crate::scheduler_worker::bind_scheduler_source_repository(
            &mut preflight,
            &self.project_root,
        );
        self.observe_claim_sources(&mut preflight, sources);
        self.observe_windows(&mut preflight, host_started_at);
        preflight.claim_launch_delivery(
            self.issue_number,
            &self.delivery_id,
            &self.materializer_id,
            self.materializer_pid,
            &self.materializer_window_id,
            crate::process::is_host_process_alive,
        )
    }

    fn claim_sources(
        &self,
        prefs: &crate::SchedulerPrefs,
    ) -> Result<SchedulerClaimSources, crate::runtime_daemon_events::SchedulerControlPublishError>
    {
        if let Some(intent) = prefs.saved_switch_resume(self.issue_number) {
            // Capture current GitHub rows before entering any prefs transaction.
            let issues = crate::scheduler_worker::refresh_scheduler_dependency_candidates(
                &self.project_root,
                monitor_dependency_roots(prefs, self.issue_number),
            )
            .map_err(|error| self.saved_dependency_hold(&error))?;
            return Ok(SchedulerClaimSources {
                issues,
                saved_operation: Some(intent.request.operation_id.clone()),
            });
        }
        let issues = crate::issue_cache::issue_cache_root_for_repo_path(&self.project_root)
            .and_then(|cache_root| {
                crate::scheduler_worker::load_cached_scheduler_candidate(
                    &cache_root,
                    self.issue_number,
                )
            })
            .into_iter()
            .collect();
        Ok(SchedulerClaimSources {
            issues,
            saved_operation: None,
        })
    }

    fn saved_dependency_hold(
        &self,
        detail: &str,
    ) -> crate::runtime_daemon_events::SchedulerControlPublishError {
        crate::runtime_daemon_events::SchedulerControlPublishError::Busy(format!(
            "{}{}: {detail}",
            crate::scheduler::MONITOR_SPAWN_HOLD_PREFIX,
            self.issue_number,
        ))
    }

    fn claim_sources_current(&self, sources: &SchedulerClaimSources) -> bool {
        use crate::scheduler::SchedulerDependencyObservation;
        if sources.saved_operation.is_none() {
            return true;
        }
        crate::issue_cache::issue_cache_root_for_repo_path(&self.project_root).is_some_and(
            |cache_root| {
                sources.issues.iter().all(|issue| {
                    crate::scheduler_worker::load_cached_scheduler_candidate(
                        &cache_root,
                        issue.number,
                    )
                    .is_some_and(|latest| {
                        SchedulerDependencyObservation::new(&latest, None).source_hash
                            == SchedulerDependencyObservation::new(issue, None).source_hash
                    })
                })
            },
        )
    }

    fn observe_claim_sources(
        &self,
        monitor: &mut crate::SchedulerState,
        sources: &SchedulerClaimSources,
    ) {
        if sources.saved_operation.is_some() {
            monitor.observe_dependency_candidates(&sources.issues);
        }
        if let Some(issue) = sources
            .issues
            .iter()
            .find(|issue| issue.number == self.issue_number)
        {
            monitor.record_candidate(issue.clone());
        }
    }

    pub fn claim_with_publishers(
        &self,
        publish_snapshot: impl FnOnce(
            &crate::SchedulerWindowSnapshot,
            &std::collections::BTreeSet<String>,
        ) -> Result<
            (),
            crate::runtime_daemon_events::SchedulerControlPublishError,
        >,
        publish_claim: impl FnOnce(
            serde_json::Value,
        ) -> Result<
            (),
            crate::runtime_daemon_events::SchedulerControlPublishError,
        >,
    ) -> Result<bool, crate::runtime_daemon_events::SchedulerControlPublishError> {
        let project_root = &self.project_root;
        let issue_number = self.issue_number;
        let delivery_id = self.delivery_id.as_str();
        let materializer_window_id = self.materializer_window_id.as_str();
        let materializer_id = self.materializer_id.clone();
        let materializer_pid = self.materializer_pid;
        let snapshot = self.snapshot.clone();
        let snapshot_tabs = self.snapshot_tabs.clone();
        let host_started_at = crate::process::host_process_start_time(materializer_pid);
        // A rejected idempotent claim can still be present in prefs. Validate
        // against the current canvas before trusting the daemon readback.
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))
                .map_err(|error| {
                crate::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(format!(
                    "launch delivery capacity read failed: {error}"
                ))
            })?;
        let sources = self.claim_sources(&prefs)?;
        if !self.preflight_claim(prefs, host_started_at, &sources) {
            if sources.saved_operation.is_some() {
                return Err(self.saved_dependency_hold(
                    "current dependency evidence does not allow materialization",
                ));
            }
            return Ok(false);
        }
        // The daemon must judge this claim against the same current canvas.
        // Waiting for its periodic scan can strand an existing-pane adoption
        // at capacity even though this GUI's preflight accepted it.
        if let Some(snapshot) = snapshot.as_ref() {
            match publish_snapshot(snapshot, &snapshot_tabs) {
                Ok(()) => {}
                Err(error) if error.allows_local_fallback() => {}
                Err(error) => return Err(error),
            }
        }
        if !self.claim_sources_current(&sources) {
            return Err(
                self.saved_dependency_hold("dependency evidence changed before materialization")
            );
        }
        let publication = publish_claim(serde_json::json!({
            "claim_launch_delivery": {
                "issue_number": issue_number,
                "delivery_id": delivery_id,
                "materializer_id": materializer_id.clone(),
                "materializer_pid": materializer_pid,
                "materializer_window_id": materializer_window_id,
            }
        }));
        match publication {
            outcome @ (Ok(())
            | Err(
                crate::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(_),
            )) => {
                let prefs = crate::load_scheduler_prefs(
                    &crate::scheduler_prefs_path_for_repo_path(project_root),
                )
                .map_err(|error| {
                    crate::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(
                        format!("launch delivery claim readback failed: {error}"),
                    )
                })?;
                // A receipt timeout can follow a durable claim. Only the
                // exact tuple proves ownership; absence remains uncertain.
                if self.matches_durable_claim(&prefs) {
                    Ok(true)
                } else {
                    outcome.map(|()| false)
                }
            }
            Err(error) if error.allows_local_fallback() => {
                let prefs = crate::load_scheduler_prefs(
                    &crate::scheduler_prefs_path_for_repo_path(project_root),
                )
                .map_err(|error| {
                    crate::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(
                        format!("launch delivery capacity read failed: {error}"),
                    )
                })?;
                if sources.saved_operation.as_deref()
                    != prefs
                        .saved_switch_resume(issue_number)
                        .map(|intent| intent.request.operation_id.as_str())
                {
                    return Ok(false);
                }
                commit_local_scheduler_control_with_timeout(
                    project_root,
                    self.fallback_timeout,
                    |monitor| {
                        if sources.saved_operation.as_deref()
                            != monitor
                                .saved_switch_resume(issue_number)
                                .map(|intent| intent.request.operation_id.as_str())
                            || !self.claim_sources_current(&sources)
                        {
                            return false;
                        }
                        self.observe_claim_sources(monitor, &sources);
                        self.observe_windows(monitor, host_started_at);
                        monitor.claim_launch_delivery(
                            issue_number,
                            delivery_id,
                            &materializer_id,
                            materializer_pid,
                            materializer_window_id,
                            crate::process::is_host_process_alive,
                        )
                    },
                )
                .and_then(|(monitor, accepted)| {
                    let owns_delivery = accepted
                        && monitor.pending_launch_delivery_id(issue_number).as_deref()
                            == Some(delivery_id);
                    if !owns_delivery && sources.saved_operation.is_some() {
                        return Err(self.saved_dependency_hold(
                            "dependency evidence or saved delivery changed before materialization",
                        ));
                    }
                    Ok(owns_delivery)
                })
            }
            Err(crate::runtime_daemon_events::SchedulerControlPublishError::Rejected(_)) => {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

pub type LocalSchedulerFallbackProjection = (
    Vec<crate::SchedulerIssue>,
    Option<String>,
    String,
    Option<(String, String)>,
);

pub fn commit_local_scheduler_control_with_timeout<T>(
    project_root: &Path,
    fallback_timeout: std::time::Duration,
    mutation: impl FnOnce(&mut crate::SchedulerState) -> T,
) -> Result<(crate::SchedulerState, T), crate::runtime_daemon_events::SchedulerControlPublishError>
{
    try_commit_local_scheduler_control_with_timeout(project_root, fallback_timeout, |monitor| {
        Ok(mutation(monitor))
    })
}

pub fn try_commit_local_scheduler_control_with_timeout<T>(
    project_root: &Path,
    fallback_timeout: std::time::Duration,
    mutation: impl FnOnce(&mut crate::SchedulerState) -> std::io::Result<T>,
) -> Result<(crate::SchedulerState, T), crate::runtime_daemon_events::SchedulerControlPublishError>
{
    let prefs_path = crate::scheduler_prefs_path_for_repo_path(project_root);
    let (cached_issues, projection_error, now, source_repository) =
        load_local_scheduler_fallback_projection(project_root);
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + fallback_timeout,
    );
    crate::try_mutate_scheduler_prefs_without_authority_fence(&prefs_path, |prefs| {
        let mut monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        monitor.set_source_repository(
            source_repository
                .as_ref()
                .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
        );
        monitor.refresh_agent_capacity(project_root);
        let result = mutation(&mut monitor)?;
        apply_local_scheduler_fallback_projection(
            &mut monitor,
            &cached_issues,
            projection_error.as_deref(),
            &now,
        );
        monitor.synchronize_agent_roster_capacity(&prefs_path)?;
        *prefs = monitor.prefs();
        Ok((monitor, result))
    })
    .map(|(_, committed)| {
        #[cfg(any(test, feature = "test-gh-guard"))]
        LOCAL_SCHEDULER_FALLBACK_COMMITS.set(LOCAL_SCHEDULER_FALLBACK_COMMITS.get() + 1);
        committed
    })
    .map_err(|error| {
        crate::runtime_daemon_events::SchedulerControlPublishError::Rejected(format!(
            "local fallback control commit failed: {error}"
        ))
    })
}

pub fn load_local_scheduler_fallback_projection(
    project_root: &Path,
) -> LocalSchedulerFallbackProjection {
    let _cache_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + local_scheduler_fallback_projection_timeout(),
    );
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    let (cached_issues, cache_error) =
        match crate::scheduler_worker::load_cached_scheduler_candidates(&cache_root) {
            Ok(issues) => (issues, None),
            Err(error) => (Vec::new(), Some(format!("issue cache failed: {error}"))),
        };
    let source_repository = crate::scheduler_worker::github_remote_owner_and_repo(project_root);
    let origin_error = source_repository.as_ref().err().map(ToString::to_string);
    (
        cached_issues,
        cache_error.or(origin_error),
        gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
        source_repository.ok(),
    )
}

pub fn apply_local_scheduler_fallback_projection(
    monitor: &mut crate::SchedulerState,
    cached_issues: &[crate::SchedulerIssue],
    projection_error: Option<&str>,
    now: &str,
) {
    monitor.expire_stale_unbound_launches(now);
    crate::scan_scheduler_candidates(monitor, cached_issues, now);
    if monitor.config.enabled {
        monitor.set_gui_connected(true);
    }
    if let Some(error) = projection_error {
        monitor.record_scan_error(now, error);
    }
}

/// Current facts captured by the one physical owner, never supplied as a claim over IPC.
pub(crate) struct OwnerAgentAdmissionInput<'a> {
    pub project_root: &'a Path,
    pub sessions_dir: &'a Path,
    pub issue_link_cache_dir: &'a Path,
    pub window_id: &'a str,
    pub materializer_id: &'a str,
    pub load_host_project_roots: &'a dyn Fn() -> Result<Vec<PathBuf>, String>,
    pub snapshot: crate::SchedulerWindowSnapshot,
    pub snapshot_tabs: std::collections::BTreeSet<String>,
    pub runtime_handles:
        &'a std::collections::HashMap<String, std::sync::Arc<gwt_terminal::PtyHandle>>,
    pub known_names: &'a std::collections::HashSet<String>,
    pub metadata: OwnerLaunchMetadata,
    pub is_continue_work: bool,
    pub restore_source: Option<&'a gwt_agent::Session>,
}
pub(crate) struct PreparedOwnerAgentAdmission {
    pub workspace_resume_context: Option<WorkspaceResumeContext>,
    pub launch_feedback_context: Option<LaunchFeedbackContext>,
    pub prepared_manual_launch_claim: Option<gwt_agent::SessionActiveLaunchHandshake>,
    pub scheduler_trust_candidate: Option<super::launch::SchedulerTrustCandidate>,
    pub scheduler_launch: bool,
    pub purpose_title: Option<String>,
}

pub(super) fn confirm_open_monitor_issue(
    project_root: &Path,
    issue_number: u64,
) -> Result<(), String> {
    let (state, updated_at) =
        crate::issue_cache::fetch_issue_state_for_launch(project_root, issue_number).map_err(
            |error| {
                format!(
                    "Cannot confirm Issue #{issue_number} is open on GitHub: {error}; {}",
                    gwt_agent::TRANSIENT_LAUNCH_RETRY_HINT
                )
            },
        )?;
    if state == gwt_github::IssueState::Open {
        return Ok(());
    }

    let result = super::monitor::publish(
        project_root,
        serde_json::json!({
            "issue_state": { "number": issue_number, "state": "closed", "updated_at": updated_at }
        }),
    );
    let result = match result {
        Err(error) if error.allows_local_fallback() => commit_local_scheduler_control_with_timeout(
            project_root,
            std::time::Duration::from_secs(5),
            |monitor| monitor.record_closed(issue_number, Some(updated_at)),
        )
        .map(|_| ()),
        other => other,
    };
    let detail = format!("Issue #{issue_number} is closed on GitHub");
    Err(match result {
        Ok(()) => detail,
        Err(error) => format!("{detail}; Monitor closure could not be recorded: {error}"),
    })
}

/// Issue #7628: a proven live Session whose worktree is `worktree`. Uncertain
/// census rows do not hold a launch (Issue #7679: leftovers can stay uncertain).
fn live_session_in_worktree(
    project_root: &Path,
    sessions_dir: &Path,
    worktree: &Path,
) -> Option<String> {
    let normalized = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let target = normalized(worktree);
    crate::session_inventory::observe_sessions(project_root, sessions_dir)
        .sessions
        .into_iter()
        .find(|session| normalized(&session.worktree_path) == target)
        .map(|session| session.session_id)
}

/// Whether `config` runs where the selected profile says. Docker falls back to
/// the host in a project without a Docker setup, as the wizard resolved it
/// (SPEC-2014 FR-034), so that is not a changed selection.
fn runs_where_selected(
    selected: gwt_agent::LaunchRuntimeTarget,
    config: &gwt_agent::LaunchConfig,
    project_root: &Path,
) -> bool {
    use gwt_agent::LaunchRuntimeTarget::{Docker, Host};
    selected == config.runtime_target
        || (selected == Docker
            && config.runtime_target == Host
            && crate::docker_launch::detect_wizard_docker_context_and_status(
                config
                    .working_dir
                    .as_deref()
                    .filter(|path| path.is_dir())
                    .unwrap_or(project_root),
            )
            .0
            .is_none())
}

/// What the start of work on an Issue leaves in the results.
struct WorkToRecord {
    work: crate::scheduler::IssueWorkSettings,
    limited: Vec<String>,
    queued_at: Option<String>,
    chosen: Option<crate::work_results::ToolChoice>,
}

/// Keep with the Session that the agent's proficiency chose its model
/// (Issue #9052).
fn record_model_rank(
    config: &mut gwt_agent::LaunchConfig,
    level: Option<crate::agent_names::Proficiency>,
) {
    config.env_vars.remove("GWT_AGENT_MODEL_RANK");
    config.env_vars.remove("GWT_AGENT_MODEL_SUBSTITUTED_FOR");
    let Some(record) = level.and_then(|level| {
        crate::launch_wizard::model_ranks::rank_record(
            &companies::tool_of(config.agent_id.command(), config.model.as_deref()),
            level,
            config.model.as_deref(),
        )
    }) else {
        return;
    };
    config
        .env_vars
        .insert("GWT_AGENT_MODEL_RANK".into(), record.rank);
    if let Some(series) = record.substituted_for {
        config
            .env_vars
            .insert("GWT_AGENT_MODEL_SUBSTITUTED_FOR".into(), series.into());
    }
}

pub(crate) fn prepare_owner_agent_admission(
    input: OwnerAgentAdmissionInput<'_>,
    config: &mut gwt_agent::LaunchConfig,
) -> Result<PreparedOwnerAgentAdmission, String> {
    // Manual preparation has already validated this immutable source and
    // converted the intent to Prepared. Reuse its name exclusion without
    // changing Fresh launch/restore semantics on config.predecessor_session_id.
    let name_predecessor_session_id = config
        .predecessor_session_id
        .clone()
        .or_else(|| input.restore_source.map(|source| source.id.clone()))
        .or_else(|| {
            matches!(
                config.execution_intent,
                gwt_agent::ExecutionLaunchIntent::PreparedManualSuccessor(_)
            )
            .then(|| {
                input
                    .metadata
                    .manual_successor
                    .as_ref()
                    .and_then(|choice| choice.expected_predecessor.as_deref())
                    .map(|source| source.session_id.clone())
            })
            .flatten()
        });
    let OwnerLaunchMetadata {
        launch_reservation_id,
        selected_agent_member_id,
        inherited_agent_name,
        workspace_resume_context,
        mut launch_feedback_context,
        deliver_pending_autonomous_answer,
        ..
    } = input.metadata;
    let is_review = config
        .env_vars
        .get("GWT_REVIEW_DISPATCH")
        .is_some_and(|value| value == "1");
    let workspace_resume_context = if is_review {
        None
    } else {
        workspace_resume_context
    };
    let scheduler_issue_number = launch_feedback_context
        .as_ref()
        .and_then(|feedback| feedback.scheduler_issue_number);
    let scheduler_trust_candidate = super::launch::scheduler_trust_candidate_from_feedback(
        &config.agent_id,
        launch_feedback_context.as_ref(),
    )?;
    // Only Monitor admission and the execution update-drain fence need the
    // host catalog. A resident PM uses neither, even on Session restore.
    let host_project_roots =
        if scheduler_issue_number.is_some() || !config.suppress_execution_control {
            (input.load_host_project_roots)()?
        } else {
            Vec::new()
        };
    let mut prepared = if let Some(issue_number) = scheduler_issue_number {
        Some(
            SchedulerSpawnAdmissionInput {
                project_root: input.project_root.into(),
                host_project_roots: host_project_roots.clone(),
                issue_number,
                target_branch: config.branch.clone().unwrap_or_default(),
                issue_link_cache_dir: input.issue_link_cache_dir.into(),
            }
            .prepare()?,
        )
    } else {
        None
    };
    if !config.suppress_execution_control && prepared.is_none() {
        if let Some(hold) = prepare_host_update_drain_launch_hold(&host_project_roots)? {
            return Err(hold);
        }
    }
    let roster_spec_number = config.linked_issue_number.and_then(|number| {
        prepared
            .as_ref()
            .and_then(|prepared| {
                prepared.monitor.inbox_item(number).and_then(|item| {
                    if gwt_github::body::is_spec_body(
                        item.issue.body.as_deref().unwrap_or_default(),
                    ) {
                        Some(number)
                    } else {
                        item.issue
                            .body
                            .as_deref()
                            .and_then(crate::knowledge_bridge::parent_spec_from_body)
                    }
                })
            })
            .or_else(|| {
                crate::scheduler_worker::cached_agent_member_spec_owner(input.project_root, number)
            })
    });
    let review_dispatch = launch_feedback_context
        .as_ref()
        .is_some_and(|feedback| feedback.scheduler_review_dispatch);
    let fresh_member_prefs = selected_agent_member_id
        .as_deref()
        .filter(|_| {
            !review_dispatch
                && !input.is_continue_work
                && input.restore_source.is_none()
                && config.session_mode == gwt_agent::SessionMode::Normal
        })
        .map(|member_id| {
            let mut prefs = crate::load_scheduler_prefs(
                &crate::scheduler_prefs_path_for_repo_path(input.project_root),
            )
            .map_err(|error| error.to_string())?;
            // As the choice of the launch did, which then has to match.
            if let Some(number) =
                scheduler_issue_number.filter(|_| !config.launch_route.is_attended())
            {
                prefs.take_up_boost(input.project_root, number);
            }
            if !prefs.environment_allows_tool(&companies::tool_of(
                config.agent_id.command(),
                config.model.as_deref(),
            )) {
                return Err(
                    "The tool is no longer available for the selected agent. Reload and try again."
                        .into(),
                );
            }
            Ok::<_, String>((member_id, prefs))
        })
        .transpose()?;
    let mut saved_switch_source = None;
    if let Some(issue_number) = scheduler_issue_number {
        let prepared = prepared.as_mut().expect("Monitor admission");
        prepared.revalidate_if_needed(&SchedulerSpawnAdmissionInput {
            project_root: input.project_root.into(),
            host_project_roots,
            issue_number,
            target_branch: config.branch.clone().unwrap_or_default(),
            issue_link_cache_dir: input.issue_link_cache_dir.into(),
        })?;
        if !review_dispatch {
            saved_switch_source = crate::scheduler::load_switch_resume_source(
                &prepared.monitor.prefs(),
                input.project_root,
                input.sessions_dir,
                issue_number,
                launch_feedback_context
                    .as_ref()
                    .and_then(|feedback| feedback.scheduler_delivery_id.as_deref()),
            )?;
            if let Some(source) = saved_switch_source.as_ref() {
                let valid_mode = match config.session_mode {
                    gwt_agent::SessionMode::Resume => config
                        .resume_session_id
                        .as_deref()
                        .zip(source.exact_resume_session_id())
                        .is_some_and(|(actual, saved)| actual == saved),
                    gwt_agent::SessionMode::Normal => config.resume_session_id.is_none(),
                    _ => false,
                };
                if config.agent_id != source.agent_id
                    || config.predecessor_session_id.as_deref() != Some(&source.id)
                    || config.branch.as_deref() != Some(&source.branch)
                    || config.working_dir.as_deref().is_none_or(|path| {
                        !crate::launch_runtime::same_worktree_path(path, &source.worktree_path)
                    })
                    || !valid_mode
                {
                    return Err(
                        "Issues launch no longer matches the exact saved Work source".into(),
                    );
                }
            }
        }
        if let Some((member_id, prefs)) = &fresh_member_prefs {
            // Issue #7859: resolve the member exactly as Issues selected it.
            // A second resolution (`member_profile`) borrowed the first saved
            // profile for a member with none of its own, so such a member
            // never matched and its launch was refused on every retry.
            // Issue #7647: on the project's environment the candidate is
            // already that environment's tool, traits and runtime options.
            // Another company's model starts as Claude Code or Codex too.
            let tool = &companies::tool_of(config.agent_id.command(), config.model.as_deref());
            let candidate = if config.launch_route.is_attended() {
                prefs.member_launch_candidate_by_hand(member_id, Some(issue_number), tool)
            } else {
                prefs.member_launch_candidate_with_tool_filter(
                    member_id,
                    Some(issue_number),
                    |candidate| candidate.eq_ignore_ascii_case(tool),
                )
            };
            let mut boost = None;
            let matches = candidate.is_some_and(|profile| {
                let (profile, boosted) = crate::execution_environments::candidate_with_boost(
                    prefs,
                    profile,
                    Some(issue_number),
                );
                boost = boosted;
                if !profile
                    .agent_id
                    .eq_ignore_ascii_case(config.agent_id.command())
                {
                    return false;
                }
                let (default_model, default_reasoning) =
                    crate::launch_wizard::default_launch_tuning(
                        config.agent_id.command(),
                        profile.model.as_deref(),
                    );
                let mut builder = gwt_agent::AgentLaunchBuilder::new(config.agent_id.clone())
                    .runtime_target(profile.runtime_target)
                    .fast_mode(profile.fast_mode && config.agent_id != gwt_agent::AgentId::Codex)
                    .codex_speed(profile.codex_speed);
                if let Some(model) = profile.model.or(default_model) {
                    builder = builder.model(model);
                }
                if let Some(reasoning) = profile.reasoning.or(default_reasoning) {
                    builder = builder.reasoning_level(reasoning);
                }
                let expected = builder.build();
                expected.model == config.model
                    && expected.reasoning_level == config.reasoning_level
                    && runs_where_selected(expected.runtime_target, config, input.project_root)
                    && expected.fast_mode == config.fast_mode
                    && expected.codex_speed == config.codex_speed
                    && config
                        .permission_decision
                        .requested_skip_permissions
                        .unwrap_or(false)
                        == profile.skip_permissions
            });
            if !matches {
                return Err(SCHEDULER_SPAWN_ADMISSION_STALE.into());
            }
            config.boost = boost;
        }
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let monitor = &mut prepared.monitor;
        if !review_dispatch
            && monitor
                .autonomous_wait(issue_number)
                .is_some_and(|wait| crate::scheduler::wait_declaration_in_force(wait, &now))
        {
            return Err(format!("Issues active wait protects Issue #{issue_number}; resume the waiting implementation before launching another producer"));
        }
        // A terminal policy status can precede physical tree cleanup. Count
        // that exact retained PTY for admission without rewriting the original
        // diagnostic/claim snapshot or replacing the shared host census.
        let mut capacity_snapshot = input.snapshot.clone();
        for window in &mut capacity_snapshot.windows {
            if !window.review_dispatch
                && matches!(
                    window.status,
                    crate::WindowProcessStatus::Error | crate::WindowProcessStatus::Stopped
                )
                && input
                    .runtime_handles
                    .get(&window.window_id)
                    .is_some_and(|handle| !handle.tree_exit_confirmed())
            {
                window.status = crate::WindowProcessStatus::Running;
            }
        }
        if let Some(started) = crate::process::host_process_start_time(std::process::id()) {
            monitor.record_window_snapshot_from_host(
                capacity_snapshot,
                std::process::id(),
                started,
                input.snapshot_tabs.clone(),
            );
        } else {
            monitor.record_window_snapshot_for_tabs(capacity_snapshot, input.snapshot_tabs.clone());
        }
        if !review_dispatch && monitor.has_monitor_pane_for_issue(issue_number) {
            return Err(format!(
                "Issues implementation pane already exists for Issue #{issue_number}"
            ));
        }
        // Issue #7628: the canvas snapshot only sees bound panes on this
        // host's tabs. Every Monitor route (fresh, answered handoff resume,
        // successor after Completed, requeue after a PR) converges here, so
        // the process census of the target worktree decides as well. A live
        // Session there holds the spawn until it exits; it never fails it.
        if !review_dispatch {
            if let Some(holder) = config.working_dir.as_deref().and_then(|worktree| {
                live_session_in_worktree(input.project_root, input.sessions_dir, worktree)
            }) {
                return Err(format!(
                    "{}{issue_number}: live Session {holder} already runs in the Issue worktree",
                    crate::scheduler::MONITOR_SPAWN_HOLD_PREFIX
                ));
            }
        }
        if let Some(reason) = monitor.launch_source_exclusion(issue_number) {
            return Err(crate::scheduler::source_admission_refusal_message(
                issue_number,
                &reason,
            ));
        }
        if !review_dispatch {
            if let Some(reason) = monitor.launch_dependency_exclusion(issue_number) {
                return Err(format!(
                    "{}{issue_number}: {reason}",
                    crate::scheduler::DEPENDENCY_ADMISSION_REFUSAL
                ));
            }
        }
        if let Some(reason) = monitor.monitor_spawn_hold_reason(issue_number, review_dispatch) {
            return Err(format!(
                "{}{issue_number}: {reason}",
                crate::scheduler::MONITOR_SPAWN_HOLD_PREFIX
            ));
        }
        if !monitor.has_capacity_for_monitor_spawn(issue_number, review_dispatch) {
            let status = monitor.agent_status_at(&now);
            return Err(format!(
                "Issues max_active reached ({}/{}) before launching Issue #{issue_number}",
                status
                    .occupied_slot_count
                    .unwrap_or(status.active_launches.len()),
                status.max_active
            ));
        }
        if !review_dispatch {
            if let Some(worktree) = config
                .working_dir
                .as_deref()
                .filter(|_| config.launch_route == gwt_agent::LaunchRoute::Autonomous)
            {
                crate::cli::execution_state::recover_missing_monitor_holder(
                    worktree,
                    input.sessions_dir,
                    issue_number,
                    &input.snapshot,
                )?;
            }
            if let Some(delivery_id) = launch_feedback_context
                .as_ref()
                .and_then(|feedback| feedback.scheduler_delivery_id.as_ref())
            {
                let claim = SchedulerLaunchClaimInput {
                    project_root: input.project_root.into(),
                    issue_number,
                    delivery_id: delivery_id.clone(),
                    materializer_window_id: input.window_id.into(),
                    materializer_id: input.materializer_id.into(),
                    materializer_pid: std::process::id(),
                    fallback_timeout: std::time::Duration::from_secs(10),
                    snapshot: Some(input.snapshot),
                    snapshot_tabs: input.snapshot_tabs,
                };
                if !claim.claim_or_reuse().map_err(|error| error.to_string())? {
                    return Err(crate::scheduler::MONITOR_DELIVERY_CLAIM_REFUSAL.into());
                }
            }
        }
    }
    if let Some(issue_number) = scheduler_issue_number {
        let feedback = launch_feedback_context.as_mut().expect("Monitor feedback");
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(input.project_root);
        if deliver_pending_autonomous_answer {
            crate::preserve_answered_handoff_resume_strategy_from_prefs(&prefs_path, issue_number)
                .map_err(|error| error.to_string())?;
            // The immutable GUI intent may have waited behind another worker.
            // Apply the current canonical mode before preparing its answer attempt.
            if crate::load_scheduler_prefs(&prefs_path)
                .map_err(|error| error.to_string())?
                .autonomous_mode
            {
                config.env_vars.insert(
                    crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV.into(),
                    "1".into(),
                );
                config.env_vars.insert(
                    crate::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV.into(),
                    issue_number.to_string(),
                );
            }
            if config.session_mode != gwt_agent::SessionMode::Resume {
                return Err("pending autonomous answer requires an exact Resume request".into());
            }
            let source_id = config
                .predecessor_session_id
                .as_deref()
                .ok_or("pending autonomous answer has no exact asking Session")?;
            let source =
                gwt_agent::Session::load(&input.sessions_dir.join(format!("{source_id}.toml")))
                    .map_err(|error| error.to_string())?;
            let pending =
                crate::pending_autonomous_handoff_resumption_from_prefs(&prefs_path, issue_number)
                    .map_err(|error| error.to_string())?
                    .ok_or("pending autonomous answer is no longer available")?;
            if pending.session_id != source.id {
                return Err("pending autonomous answer asking Session changed".into());
            }
            let preparation = super::monitor::prepare_scheduler_handoff_delivery(
                &prefs_path,
                issue_number,
                &source,
                input.window_id,
                feedback.scheduler_delivery_id.as_deref(),
                input.materializer_id,
                false,
            )?;
            match preparation {
                Some(crate::AutonomousHandoffDeliveryPreparation::Ready(attempt)) => {
                    config.args.push(attempt.prompt.clone());
                    feedback.scheduler_autonomous_handoff = Some(attempt);
                }
                Some(crate::AutonomousHandoffDeliveryPreparation::Backoff {
                    retry_not_before,
                    ..
                }) => {
                    return Err(format!(
                    "answered autonomous handoff delivery is in backoff until {retry_not_before}"
                ))
                }
                Some(crate::AutonomousHandoffDeliveryPreparation::Ambiguous { reason, .. }) => {
                    return Err(reason)
                }
                _ => return Err("answered autonomous handoff delivery is already in flight".into()),
            }
        }
    }
    let resume_title = workspace_resume_context
        .as_ref()
        .and_then(WorkspaceResumeContext::purpose_title);
    let purpose_title = if is_review {
        config
            .linked_issue_number
            .map(|number| format!("Review · Issue #{number}"))
    } else if resume_title.is_some() {
        resume_title
    } else if let Some(prepared) = &prepared {
        prepared.purpose_title.clone()
    } else {
        agent_launch_purpose_title(
            input.project_root,
            config.linked_issue_number,
            config.branch.as_deref(),
            input.issue_link_cache_dir,
        )
        .map_err(|error| error.to_string())?
    };
    let is_pm = config
        .working_dir
        .as_deref()
        .is_some_and(crate::pm_registry::is_canonical_pm_worktree);
    if is_pm {
        if let Some(reservation) = config.env_vars.get("GWT_AGENT_RESERVATION_ID").cloned() {
            let member_id = config
                .env_vars
                .get("GWT_AGENT_MEMBER_ID")
                .ok_or("PM reservation has no captured member")?;
            let assignment =
                crate::agent_registry::pm_assignment(input.project_root, member_id, &reservation)
                    .map_err(|error| error.to_string())?
                    .ok_or("PM reservation is unavailable")?;
            if assignment.pm_profile_revision.as_ref()
                != config.env_vars.get("GWT_PM_PROFILE_REVISION")
            {
                return Err("Captured PM conversation profile changed; retry Resume".into());
            }
            let member = crate::agent_registry::SessionMemberSnapshot::load()
                .and_then(|snapshot| {
                    snapshot.member_in_project(
                        &gwt_core::paths::project_scope_hash(input.project_root),
                        member_id,
                    )
                })
                .map_err(|error| error.to_string())?
                .ok_or("PM member is unavailable")?;
            config.env_vars.insert("GWT_AGENT_NAME".into(), member.name);
        } else {
            if let Some(source_id) = config.predecessor_session_id.as_deref() {
                let handle = crate::pm_registry::pm_restart_handle(
                    &config.agent_id,
                    config
                        .working_dir
                        .as_deref()
                        .expect("canonical PM worktree"),
                    input.sessions_dir,
                    source_id,
                )?;
                if config.session_mode != gwt_agent::SessionMode::Resume
                    || config.resume_session_id.as_deref() != Some(handle.as_str())
                {
                    return Err("The saved PM conversation changed. Retry Restart.".into());
                }
            }
            let expected = config
                .env_vars
                .get("GWT_PM_EXPECTED_MEMBER_ID")
                .ok_or("Reload PM status before starting a NEW conversation")?
                .clone();
            let revision = config
                .env_vars
                .get("GWT_PM_PROFILE_REVISION")
                .ok_or("Reload PM launch settings before starting a NEW conversation")?
                .clone();
            let token = uuid::Uuid::new_v4().to_string();
            let worktree = config
                .working_dir
                .as_deref()
                .expect("canonical PM worktree");
            let prepared = crate::agent_registry::reserve_new_pm_member_from_draft(
                input.project_root,
                input.sessions_dir,
                worktree,
                &token,
                &crate::agent_registry::PmLaunchDraft {
                    predecessor_session_id: config.predecessor_session_id.as_deref(),
                    member_id: (!expected.is_empty()).then_some(expected.as_str()),
                    profile_revision: &revision,
                    agent_id: config.agent_id.command(),
                    model: config.model.as_deref(),
                    reasoning: config.reasoning_level.as_deref(),
                    codex_speed: config.codex_speed,
                    fast_mode: config.fast_mode,
                },
            )
            .map_err(|error| error.to_string())?;
            record_model_rank(config, Some(crate::pm_registry::PM_LEVEL));
            config.env_vars.insert(
                "GWT_AGENT_MEMBER_ID".into(),
                prepared.member.agent_member_id,
            );
            config
                .env_vars
                .insert("GWT_AGENT_RESERVATION_ID".into(), token);
            config
                .env_vars
                .insert("GWT_AGENT_NAME".into(), prepared.member.name);
            config.env_vars.remove("GWT_PM_EXPECTED_MEMBER_ID");
        }
    } else if is_review {
        config.env_vars.remove("GWT_AGENT_MEMBER_ID");
        config.env_vars.remove("GWT_AGENT_RESERVATION_ID");
        let token = uuid::Uuid::new_v4().to_string();
        let reviewer = config
            .linked_issue_number
            .filter(|_| {
                review_dispatch
                    && input.restore_source.is_none()
                    && inherited_agent_name.is_none()
                    && name_predecessor_session_id.is_none()
            })
            .and_then(|issue| {
                crate::agent_names::reserve_review_member(
                    input.project_root,
                    input.sessions_dir,
                    &token,
                    issue,
                    config.agent_id.command(),
                    input.known_names,
                )
            });
        if let Some(member) = reviewer {
            config
                .env_vars
                .insert("GWT_AGENT_MEMBER_ID".into(), member.agent_member_id);
            config
                .env_vars
                .insert("GWT_AGENT_RESERVATION_ID".into(), token);
            config.env_vars.insert("GWT_AGENT_NAME".into(), member.name);
        } else {
            let history = gwt_core::paths::gwt_project_dir_for_repo_path(input.project_root)
                .join("agent-names.jsonl");
            let inherited = inherited_agent_name.or_else(|| {
                name_predecessor_session_id
                    .as_ref()
                    .and_then(|id| {
                        gwt_agent::Session::load(&input.sessions_dir.join(format!("{id}.toml")))
                            .ok()
                    })
                    .and_then(|session| session.agent_name)
            });
            let name = match inherited {
                Some(name) => {
                    let mut known = std::collections::HashSet::from([name.clone()]);
                    if is_review && !is_pm {
                        crate::agent_names::ensure_available_initial(&name, input.known_names)?;
                        known.extend(input.known_names.iter().cloned());
                    }
                    crate::agent_names::remember(&history, &known)?;
                    name
                }
                None => {
                    let language = gwt_config::Settings::load()
                        .map(|settings| settings.ai.effective_language())
                        .unwrap_or("en");
                    crate::agent_names::allocate(
                        &history,
                        language,
                        input.known_names,
                        input.known_names,
                    )?
                }
            };
            config.env_vars.insert("GWT_AGENT_NAME".into(), name);
        }
    } else {
        let reservation_id = config
            .env_vars
            .get("GWT_AGENT_RESERVATION_ID")
            .filter(|_| inherited_agent_name.is_some())
            .cloned()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        // Quick Start Resume carries an exact predecessor but does not use the
        // saved-window restore entrypoint. Bind it to the same persisted member,
        // including when that member now has a different tool for future work.
        let quick_start_source = if input.restore_source.is_none()
            && saved_switch_source.is_none()
            && config.session_mode == gwt_agent::SessionMode::Resume
        {
            config
                .predecessor_session_id
                .as_deref()
                .map(|id| -> Result<Option<gwt_agent::Session>, String> {
                    gwt_agent::validate_session_id_path_component(id)?;
                    let source =
                        gwt_agent::Session::load(&input.sessions_dir.join(format!("{id}.toml")))
                            .map_err(|error| error.to_string())?;
                    let same_handle = source
                        .exact_resume_session_id()
                        .zip(config.resume_session_id.as_deref())
                        .is_some_and(|(saved, requested)| saved == requested);
                    let same_worktree = match &config.working_dir {
                        Some(path) => std::fs::canonicalize(path)
                            .ok()
                            .zip(std::fs::canonicalize(&source.worktree_path).ok())
                            .is_some_and(|(requested, saved)| requested == saved),
                        // The worktree was cleaned up. The launch makes it anew
                        // from its branch.
                        None => {
                            !source.worktree_path.exists()
                                && config.branch.as_deref() == Some(source.branch.as_str())
                        }
                    };
                    if source.id != id
                        || source.agent_id != config.agent_id
                        || !same_handle
                        || !same_worktree
                    {
                        return Err(
                            "Saved conversation changed. Reload Quick Start and retry Resume."
                                .into(),
                        );
                    }
                    // Sessions predating registered members keep the existing
                    // generic allocation path; they cannot claim this exemption.
                    Ok(crate::agent_names::registered_session_member_id(&source)?.map(|_| source))
                })
                .transpose()?
                .flatten()
        } else {
            None
        };
        // A conversation whose member is not registered any more goes on under
        // the next free place (work-slots FR-021).
        let registered_source = input
            .restore_source
            .or(saved_switch_source.as_ref())
            .or(quick_start_source.as_ref())
            .map(|source| {
                crate::agent_names::registered_session_member_id(source)
                    .map(|member| member.map(|_| source))
            })
            .transpose()?
            .flatten();
        let own_member = registered_source.map(|source| {
            crate::agent_names::reserve_project_member_for_session_delivery(
                input.project_root,
                input.sessions_dir,
                &reservation_id,
                config.linked_issue_number,
                roster_spec_number,
                source,
                launch_feedback_context
                    .as_ref()
                    .and_then(|feedback| feedback.scheduler_delivery_id.as_deref()),
            )
        });
        let member = match own_member {
            // Its member works on something else since. A conversation that is
            // opened again by hand then goes on under the next free place.
            Some(Err(error))
                if quick_start_source.is_some() && error == crate::agent_names::NO_IDLE_MEMBER =>
            {
                None
            }
            Some(own) => Some(own?),
            None => None,
        };
        let member = match member {
            Some(member) => member,
            None => crate::agent_names::reserve_project_member_for_agent(
                input.project_root,
                input.sessions_dir,
                &reservation_id,
                config.linked_issue_number,
                roster_spec_number,
                launch_feedback_context
                    .as_ref()
                    .and_then(|feedback| feedback.scheduler_delivery_id.as_deref())
                    .or(launch_reservation_id.as_deref()),
                config
                    .env_vars
                    .get("GWT_AGENT_MEMBER_ID")
                    .filter(|_| inherited_agent_name.is_some() || input.is_continue_work)
                    .map(String::as_str),
                &companies::tool_of(config.agent_id.command(), config.model.as_deref()),
                selected_agent_member_id.as_deref(),
            )?,
        };
        let assignment = member.assignment.as_ref().expect("reserved assignment");
        let worked_issue = scheduler_issue_number.or(config.linked_issue_number);
        let work = worked_issue.and_then(|number| {
            let path = crate::scheduler_prefs_path_for_repo_path(input.project_root);
            let prefs = crate::load_scheduler_prefs(&path).ok()?;
            let store = crate::execution_environments::load_for_work().ok();
            let own = config.agent_id.command();
            let mut work = prefs.work_to_start(store.as_ref(), number, Some(own));
            if config.boost.is_some() {
                work.level = crate::agent_names::Proficiency::Level3;
            }
            let chosen = store.map(|store| {
                let tool = companies::tool_of(own, config.model.as_deref());
                let by_hand = config.launch_route.is_attended();
                prefs.why_tool(&store, &work, &tool, by_hand)
            });
            Some(WorkToRecord {
                limited: prefs.tools_at_limit(),
                queued_at: prefs.queued_here_at(number),
                chosen,
                work,
            })
        });
        // A session without an Issue has no level to record.
        record_model_rank(config, work.as_ref().map(|start| start.work.level));
        if let Some(number) = worked_issue.filter(|_| review_dispatch) {
            if let Err(error) = crate::work_results::merges::record_review(
                input.project_root,
                number,
                config.agent_id.command(),
                config.model.as_deref(),
            ) {
                tracing::warn!(%error, number, "who reviews this work could not be recorded");
            }
        }
        // Only a session that starts work counts: a resumed conversation goes
        // on with its own, and a review judges somebody else's.
        if let Some(number) = worked_issue.filter(|_| {
            !review_dispatch
                && !input.is_continue_work
                && input.restore_source.is_none()
                && saved_switch_source.is_none()
                && config.session_mode == gwt_agent::SessionMode::Normal
        }) {
            let sent_back = crate::scheduler_launch_delivery_notes(
                &crate::scheduler_prefs_path_for_repo_path(input.project_root),
                number,
                launch_feedback_context
                    .as_ref()
                    .and_then(|feedback| feedback.scheduler_delivery_id.as_deref()),
            )
            .requeue_reason
            .is_some();
            let start = crate::work_results::WorkStart {
                tool: config.agent_id.command(),
                model: config.model.as_deref(),
                kind: work.as_ref().and_then(|start| start.work.kind),
                level: work.as_ref().map(|start| start.work.level),
                sent_back,
                boosted: config.boost.is_some(),
                queued_at: work.as_ref().and_then(|start| start.queued_at.clone()),
                chosen: work.as_ref().and_then(|start| start.chosen.clone()),
                limited: work.map(|start| start.limited).unwrap_or_default(),
            };
            if let Err(error) = crate::work_results::record_start(input.project_root, number, start)
            {
                tracing::warn!(%error, number, "the start of this work could not be recorded");
            }
        }
        config
            .env_vars
            .insert("GWT_AGENT_MEMBER_ID".into(), member.agent_member_id);
        config.env_vars.insert(
            "GWT_AGENT_RESERVATION_ID".into(),
            assignment.reservation_id.clone(),
        );
        config.env_vars.insert("GWT_AGENT_NAME".into(), member.name);
    }
    let prepared_manual_launch_claim =
        match super::continuation::claim_prepared_manual_successor_launch(
            input.sessions_dir,
            input.project_root,
            config,
        ) {
            Ok(claim) => claim,
            Err(error) => {
                if let Some((member, reservation)) = config
                    .env_vars
                    .get("GWT_AGENT_MEMBER_ID")
                    .zip(config.env_vars.get("GWT_AGENT_RESERVATION_ID"))
                {
                    if is_pm {
                        if input.restore_source.is_none() {
                            if let Err(cleanup) = crate::agent_registry::cancel_unspawned_pm_member(
                                input.project_root,
                                input.sessions_dir,
                                member,
                                reservation,
                                None,
                                None,
                            ) {
                                return Err(format!("{error}; PM reservation retained pending exact reconciliation: {cleanup}"));
                            }
                        }
                    } else {
                        let _ = crate::agent_names::release_project_member(
                            input.project_root,
                            input.sessions_dir,
                            member,
                            reservation,
                        );
                    }
                }
                return Err(error);
            }
        };
    Ok(PreparedOwnerAgentAdmission {
        workspace_resume_context,
        launch_feedback_context,
        prepared_manual_launch_claim,
        scheduler_trust_candidate,
        scheduler_launch: scheduler_issue_number.is_some()
            || (config.automatic_restore
                && input
                    .restore_source
                    .is_some_and(is_autonomous_review_source)),
        purpose_title,
    })
}

pub fn inflight_launch_key(tab_id: &str, config: &gwt_agent::LaunchConfig) -> Option<String> {
    let branch = config
        .branch
        .as_deref()
        .map(crate::launch_runtime::normalize_branch_name)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_default();
    let dir = config
        .working_dir
        .as_deref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    if branch.is_empty() && dir.is_empty() {
        return None;
    }
    let agent = config.agent_id.command();
    let resume = config.resume_session_id.as_deref().unwrap_or_default();
    Some(format!(
        "{tab_id}\u{001f}{agent}\u{001f}{branch}\u{001f}{dir}\u{001f}{resume}"
    ))
}

/// Read the existing host project catalog; it does not grant project mutation authority.
pub(crate) fn owner_host_project_roots(project_root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut roots =
        crate::persistence::load_session_state(&gwt_core::paths::gwt_session_state_path())
            .map_err(|error| error.to_string())?
            .tabs
            .into_iter()
            .map(|tab| tab.project_root)
            .collect::<Vec<_>>();
    roots.push(project_root.into());
    let (catalog_roots, metrics) =
        owner_host_project_catalog().map_err(|error| error.to_string())?;
    tracing::debug!(target: "gwt::project_catalog", ?metrics, "host project catalog observed");
    roots.extend(catalog_roots);
    roots.sort();
    roots.dedup();
    Ok(roots)
}

#[cfg(test)]
mod project_catalog_tests {
    use super::owner_host_project_roots;
    use gwt_core::daemon::{persist_endpoint, DaemonEndpoint, RuntimeScope, RuntimeTarget};

    #[test]
    fn owner_host_project_roots_excludes_missing_roots_and_dead_hosts() {
        let arena = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(arena.path());
        let current = arena.path().join("current");
        let live = arena.path().join("live");
        let dead = arena.path().join("dead");
        let missing = arena.path().join("removed-test-root");
        for root in [&current, &live, &dead] {
            std::fs::create_dir(root).unwrap();
        }
        for (name, root, pid) in [
            ("live", &live, std::process::id()),
            ("dead", &dead, 0),
            ("missing", &missing, std::process::id()),
        ] {
            let scope = RuntimeScope::new(name, "host", root.clone(), RuntimeTarget::Host).unwrap();
            let path = scope.endpoint_path(&gwt_core::paths::gwt_home());
            persist_endpoint(
                &path,
                &DaemonEndpoint::new(scope, pid, "test".into(), "test".into(), "test".into()),
            )
            .unwrap();
        }
        let mut expected = vec![current.clone(), dunce::canonicalize(live).unwrap()];
        expected.sort();
        assert_eq!(owner_host_project_roots(&current).unwrap(), expected);
    }
}

/// Facts read from the exact Worktree's execution diagnosis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionTerminalFacts {
    pub status: crate::cli::execution_state::ExecutionDiagnosisState,
    pub binding: crate::cli::execution_state::ExecutionBindingState,
    pub owner_number: Option<u64>,
    /// Completion belongs to this window's Session, not a previous launch.
    pub session_matches_execution: bool,
    /// `settlement_severity == "clear"`.
    pub settlement_clear: bool,
    /// Warning-only bookkeeping with authenticated current-generation provenance.
    pub settlement_warning_authorized: bool,
    pub settlement_obligation_open: bool,
    pub open_obligations: usize,
    /// Issue #4783 AC-1: the generation was Blocked by a revoked-launch
    /// release — what `issue.monitor.stop` writes on the ledger. Durable on
    /// the execution side, so it still says "stopped through the Monitor"
    /// after the Monitor prefs lost the hold (a requeue, a prefs reset, a
    /// different store) and until `execution.reopen` clears it.
    pub launch_revoked: bool,
}

impl ExecutionTerminalFacts {
    pub fn matches_completed_session(
        &self,
        session: &gwt_agent::Session,
        read_record: impl FnOnce(
            &Path,
        ) -> std::io::Result<
            Option<crate::cli::execution_state::ExecutionControlRecord>,
        >,
    ) -> bool {
        if self.status != crate::cli::execution_state::ExecutionDiagnosisState::Completed {
            return false;
        }
        read_record(&session.worktree_path)
            .ok()
            .flatten()
            .is_some_and(|record| {
                crate::cli::execution_state::integrity_ok(&record)
                    && record.primary_session_id == session.id
                    && Some(record.owner_number) == self.owner_number
                    && record.status
                        == crate::cli::execution_state::ExecutionControlStatus::Completed
            })
    }

    pub fn from_diagnosis(
        diagnosis: &crate::cli::execution_state::ExecutionDiagnosisSnapshot,
    ) -> Self {
        Self {
            status: diagnosis.ecr_status,
            binding: diagnosis.binding_state,
            owner_number: diagnosis.owner_number,
            session_matches_execution: false,
            settlement_clear: diagnosis.settlement_severity == "clear",
            settlement_warning_authorized: diagnosis.settlement_severity == "warning"
                && diagnosis.work_event_receipt_matches_current_generation == Some(true),
            settlement_obligation_open: diagnosis.settlement_obligation_open,
            open_obligations: diagnosis.open_obligations.len(),
            launch_revoked: diagnosis.ecr_status
                == crate::cli::execution_state::ExecutionDiagnosisState::Blocked
                && diagnosis.missing_verification.as_deref()
                    == Some(crate::cli::execution_state::REVOKED_LAUNCH_MISSING_VERIFICATION),
        }
    }
}

/// Facts read from the repository-scoped Issues prefs for one window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MonitorTerminalFacts {
    /// The Monitor durably binds this exact window to the linked Issue.
    pub binds_this_window: bool,
    /// The Monitor durably binds the linked Issue to a *different* window:
    /// this launch was replaced (failover / relaunch), i.e. revoked.
    pub binds_other_window: bool,
    /// A durable closed-Issue record (Released) or validated Issue-wide
    /// completion (Merged) exists for the linked Issue.
    pub issue_closed: bool,
    /// The row is parked for a human (`needs_human`).
    pub needs_human: bool,
    /// The Issue holds a failure record (launch / agent failure, or an
    /// operator stop hold).
    pub failure_hold: bool,
    /// Issue #4802 AC-3: the hold is an operator stop through the Monitor.
    pub monitor_stopped: bool,
}

impl MonitorTerminalFacts {
    pub fn from_monitor(
        monitor: &crate::SchedulerState,
        issue_number: u64,
        window_id: &str,
    ) -> Self {
        let facts = monitor.terminal_window_facts(issue_number, window_id);
        Self {
            binds_this_window: facts.binds_this_window,
            binds_other_window: facts.binds_other_window,
            issue_closed: facts.issue_closed,
            needs_human: facts.needs_human,
            failure_hold: facts.failure_hold,
            monitor_stopped: facts.monitor_stopped,
        }
    }
}

/// Everything the canonical terminal predicate consumes. `None` for a fact
/// means it could not be read; every such reading fails closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalWindowFacts {
    pub linked_issue: Option<u64>,
    pub session_status: Option<gwt_agent::AgentStatus>,
    pub window_status: WindowProcessStatus,
    pub execution: Option<ExecutionTerminalFacts>,
    pub monitor: Option<MonitorTerminalFacts>,
}

/// Why a window is eligible for automatic terminal cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCloseReason {
    /// FR-044 (a): Completed ECR, Terminal binding, clear settlement, no open
    /// obligation.
    SettledExecution,
    /// FR-044 (b): durable closed / completed Issue record.
    ClosedIssue,
    /// A completed idle writer of a closed Issue retains only bookkeeping warnings.
    ClosedIssueBookkeepingWarning,
    /// FR-044 (c): the Monitor durably replaced this launch with another
    /// window and this one is no longer running.
    RevokedLaunch,
    /// Issue #4802 AC-3: an idle pane whose Issue the Monitor bound to another
    /// window, and whose Session is not the Issue's execution writer — the
    /// duplicate a relaunch left behind.
    LostOwnership,
    /// Issue #4802 AC-3: an idle pane of an Issue the operator stopped
    /// through the Monitor.
    MonitorStopped,
}

impl TerminalCloseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SettledExecution => "settled_execution",
            Self::ClosedIssue => "closed_issue",
            Self::ClosedIssueBookkeepingWarning => "closed_issue_bookkeeping_warning",
            Self::RevokedLaunch => "revoked_launch",
            Self::LostOwnership => "lost_ownership",
            Self::MonitorStopped => "monitor_stopped",
        }
    }
}

/// The canonical terminal predicate (FR-044). Pure; every fact is an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCloseEligibility {
    Eligible(TerminalCloseReason),
    Ineligible(&'static str),
}

/// FR-044: decide whether one Issue-linked Agent window may be closed by the
/// runtime. Missing, stale, corrupt, or unreadable facts fail closed; so do
/// NeedsHuman, Error / Interrupted / Blocked, open action obligations, and windows
/// the Monitor still tracks without a terminal fact.
pub fn classify_terminal_window(facts: &TerminalWindowFacts) -> TerminalCloseEligibility {
    use crate::cli::execution_state::{ExecutionBindingState, ExecutionDiagnosisState};
    use TerminalCloseEligibility::{Eligible, Ineligible};

    let Some(issue_number) = facts.linked_issue else {
        return Ineligible("no_linked_issue");
    };
    // An Error pane is a diagnostic the operator may still need to read
    // (AS-42 / AS-45); pre-PTY Monitor failures converge through their own
    // acknowledged path instead.
    if facts.window_status == WindowProcessStatus::Error {
        return Ineligible("window_error");
    }
    let Some(session_status) = facts.session_status else {
        return Ineligible("session_unreadable");
    };
    if session_status == gwt_agent::AgentStatus::Interrupted {
        return Ineligible("session_interrupted");
    }
    let Some(monitor) = facts.monitor.as_ref() else {
        return Ineligible("monitor_unreadable");
    };
    // Issue #4802 AC-3: ahead of the hold checks, because a Monitor stop is
    // itself a hold, and ahead of the obligation checks, because a pane that
    // lost ownership is not the writer those obligations belong to.
    if let Some(reason) = orphaned_idle_pane_reason(facts, monitor, session_status) {
        return Eligible(reason);
    }
    if monitor.needs_human {
        return Ineligible("needs_human");
    }
    if monitor.failure_hold {
        return Ineligible("failure_hold");
    }
    let Some(execution) = facts.execution.as_ref() else {
        return Ineligible("execution_unreadable");
    };
    if matches!(
        execution.status,
        ExecutionDiagnosisState::Blocked | ExecutionDiagnosisState::Corrupt
    ) || execution.binding == ExecutionBindingState::Corrupt
    {
        return Ineligible("execution_blocked_or_corrupt");
    }
    // Issue #3590 / T-050: retain the warning and its original receipt, but
    // let this exact completed idle writer return its physical Monitor slot.
    if monitor.issue_closed
        && execution.status == ExecutionDiagnosisState::Completed
        && execution.binding == ExecutionBindingState::Terminal
        && execution.owner_number == Some(issue_number)
        && execution.session_matches_execution
        && execution.settlement_warning_authorized
        && execution.open_obligations == 0
        && matches!(
            facts.window_status,
            WindowProcessStatus::Idle | WindowProcessStatus::Stopped
        )
        && matches!(
            session_status,
            gwt_agent::AgentStatus::Idle | gwt_agent::AgentStatus::Stopped
        )
    {
        return Eligible(TerminalCloseReason::ClosedIssueBookkeepingWarning);
    }
    if execution.settlement_obligation_open || execution.open_obligations > 0 {
        return Ineligible("obligation_open");
    }

    // (b) durable closed / completed Issue record.
    if monitor.issue_closed {
        return Eligible(TerminalCloseReason::ClosedIssue);
    }
    // Issue #4783 AC-R1: a fresh launch may still read its predecessor's
    // Completed record before activation. It is not this Session's delivery.
    if execution.status == ExecutionDiagnosisState::Completed
        && !execution.session_matches_execution
    {
        return Ineligible("execution_session_mismatch");
    }
    // (a) fully settled execution for this exact owner.
    if execution.status == ExecutionDiagnosisState::Completed
        && execution.binding == ExecutionBindingState::Terminal
        && execution.settlement_clear
        && execution.owner_number == Some(issue_number)
    {
        return Eligible(TerminalCloseReason::SettledExecution);
    }
    // (c) the Monitor durably replaced this launch and nothing runs here.
    if monitor.binds_other_window
        && !monitor.binds_this_window
        && facts.window_status == WindowProcessStatus::Stopped
        && session_status == gwt_agent::AgentStatus::Stopped
    {
        return Eligible(TerminalCloseReason::RevokedLaunch);
    }
    if monitor.binds_this_window {
        return Ineligible("monitor_tracking_unsettled");
    }
    Ineligible("not_terminal")
}

/// Issue #4802 AC-3: an idle pane nothing owns any more.
///
/// The close predicate used to reach only a fully Stopped revoked launch, so
/// the prompt-ready duplicates a relaunch left behind and the panes of Issues
/// the operator stopped stayed on the canvas indefinitely. Both are closed
/// here, and only while idle: a pane in a turn (Running / Starting / Waiting)
/// or held for recovery (Interrupted) is never a candidate, which keeps the
/// #3482 rule that a working pane is not killed. A pane the Monitor still
/// binds is never orphaned, and an unreadable or corrupt execution record
/// fails closed.
fn orphaned_idle_pane_reason(
    facts: &TerminalWindowFacts,
    monitor: &MonitorTerminalFacts,
    session_status: gwt_agent::AgentStatus,
) -> Option<TerminalCloseReason> {
    use crate::cli::execution_state::{ExecutionBindingState, ExecutionDiagnosisState};

    if monitor.binds_this_window {
        return None;
    }
    let idle = matches!(
        facts.window_status,
        WindowProcessStatus::Idle | WindowProcessStatus::Stopped
    ) && matches!(
        session_status,
        gwt_agent::AgentStatus::Idle | gwt_agent::AgentStatus::Stopped
    );
    if !idle {
        return None;
    }
    let execution = facts.execution.as_ref()?;
    if execution.status == ExecutionDiagnosisState::Corrupt
        || execution.binding == ExecutionBindingState::Corrupt
    {
        return None;
    }
    if monitor.monitor_stopped {
        return Some(TerminalCloseReason::MonitorStopped);
    }
    // The Session that still holds the execution generation is the writer:
    // closing it would strand the Work, whichever window the Monitor binds.
    if monitor.binds_other_window
        && !monitor.needs_human
        && execution.binding != ExecutionBindingState::Bound
    {
        return Some(TerminalCloseReason::LostOwnership);
    }
    None
}

/// Issue #4441: translate one close-side ineligibility cause into a
/// restore-side admission.
///
/// [`classify_terminal_window`] answers a single question — *may the runtime
/// close this window?* — so every fact it cannot prove comes back as
/// `Ineligible`, which is the safe answer for closing. Restore has the
/// opposite polarity, and it used to read the whole `Ineligible` family as
/// permission to spawn. That inversion is why `issue.monitor.stop` respawned
/// the row it stopped: the stop writes `failed_issues`, which reads as
/// `failure_hold`, which the close side reports as "do not close" and restore
/// then took as "do spawn". The operator's only lever recreated the window it
/// was pressed to remove.
///
/// So the mapping is an allowlist. Only the causes that positively establish
/// that the Work is still live admit a restore; everything else refuses, and
/// **a cause added to the close predicate later refuses by default** instead of
/// silently becoming a new way to respawn a finished window.
fn restore_admission_for_ineligible(cause: &'static str) -> RestoreAdmission {
    match cause {
        // The Work is live, or there is no Issue-linked Work to read at all
        // (a PM pane, a manual launch). These are the restores that should
        // happen.
        //
        // Interrupted Sessions retain exact auto-resume. Blocked generations
        // are refused separately below; corrupt-state behavior stays unchanged.
        "no_linked_issue"
        | "not_terminal"
        | "monitor_tracking_unsettled"
        | "obligation_open"
        | "execution_blocked_or_corrupt"
        | "session_interrupted" => RestoreAdmission::Admit,
        // Issue #4441 (AC-3): Issues is holding this row. A hold is
        // reversible, so the placeholder and the restore flag stay: releasing
        // the row brings the window back.
        "needs_human" | "failure_hold" => RestoreAdmission::RefuseHeld(cause),
        // Issue #4143: the canonical facts could not be read. Spawning on an
        // unreadable fact is what turned one descriptor exhaustion (#4142) into
        // 254 respawned windows, 135 of which died before PTY start. An
        // unreadable fact is no evidence that the window is finished either, so
        // the placeholder survives for the next generation to answer.
        //
        // `window_error` is the same answer for a different reason: an error
        // pane is a diagnostic the operator may still need, and respawning it
        // automatically is what #4143 (AC-3) removed.
        "session_unreadable"
        | "monitor_unreadable"
        | "execution_unreadable"
        | "window_error"
        | "execution_session_mismatch" => RestoreAdmission::RefuseUnprovable(cause),
        // A cause this function does not name is, by definition, one it could
        // not establish. Refusing here is what keeps a later addition to the
        // close predicate from becoming a new way to respawn a finished window.
        _ => RestoreAdmission::RefuseUnprovable(cause),
    }
}

/// Issue #4143 (AC-2): the admission decision for one restore candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreAdmission {
    /// The Work is live, or the Session carries no Issue-linked Work at all.
    Admit,
    /// The Work is provably terminal: disable restore and drop the
    /// placeholder so the window stops coming back.
    RefuseTerminal(TerminalCloseReason),
    /// The owner is closed, but cleanup must retain its diagnostic window.
    RefuseRetainedTerminal,
    /// Issue #4802 (AC-4): the execution reached Completed, so the Work is
    /// finished even while a settlement obligation is open. Do not spawn;
    /// keep the placeholder as the diagnostic.
    RefuseCompletedWork,
    /// Issue #5510 AC-3: keep the placeholder but let the stale Active holder
    /// reach the reaper and the Monitor's existing fresh-launch recovery.
    RefuseFreshSession,
    /// Issue #4441 (AC-3): Issues is holding this row. Do not
    /// spawn, but keep the placeholder — the hold is reversible.
    RefuseHeld(&'static str),
    /// The canonical facts could not be read. Do not spawn, but keep the
    /// placeholder: the next generation may be able to prove the answer.
    RefuseUnprovable(&'static str),
}

/// FR-047 / Issue #4143 (AC-2) / Issue #4802 (AC-4): the restore decision for
/// one Issue-linked Session, from the canonical facts. `has_window` is whether
/// a persisted placeholder names the exact window; an orphan Session has no
/// identity to compare against the Monitor binding.
pub fn restore_admission_for_facts(
    facts: &TerminalWindowFacts,
    has_window: bool,
) -> RestoreAdmission {
    match classify_terminal_window(facts) {
        TerminalCloseEligibility::Eligible(
            TerminalCloseReason::RevokedLaunch | TerminalCloseReason::LostOwnership,
        ) if !has_window => RestoreAdmission::Admit,
        // Issue #4441 AC-3 / #4802 AC-4: a stop is a reversible hold, so
        // nothing spawns but the placeholder stays for the release.
        TerminalCloseEligibility::Eligible(TerminalCloseReason::MonitorStopped) => {
            RestoreAdmission::RefuseHeld("monitor_stopped")
        }
        TerminalCloseEligibility::Eligible(reason) => RestoreAdmission::RefuseTerminal(reason),
        // Reopened #4143: diagnostic retention is not permission to
        // restart a closed owner's process. Keep its placeholder, but
        // refuse automatic spawn even for Blocked/open-obligation ECRs.
        // This outranks the per-cause mapping below, which answers "could
        // this cause be established", not "is this owner finished".
        TerminalCloseEligibility::Ineligible(_)
            if facts
                .monitor
                .as_ref()
                .is_some_and(|monitor| monitor.issue_closed) =>
        {
            RestoreAdmission::RefuseRetainedTerminal
        }
        // Issue #4783 AC-1: preserve the specific operator-stop reason even
        // after Monitor prefs lose their hold. The ledger marker keeps the
        // diagnostic placeholder without spawning; explicit reopen lifts it.
        TerminalCloseEligibility::Ineligible(_)
            if facts
                .execution
                .as_ref()
                .is_some_and(|execution| execution.launch_revoked) =>
        {
            RestoreAdmission::RefuseHeld("launch_revoked")
        }
        // Issue #4802 AC-4: an execution that reached Completed is
        // finished Work even while a settlement obligation is still open.
        // Restarting its agent is what brought finished Issues' windows
        // back after a restart; the placeholder is retained as the
        // diagnostic, but nothing spawns.
        TerminalCloseEligibility::Ineligible(_)
            if facts.execution.as_ref().is_some_and(|execution| {
                execution.status == crate::cli::execution_state::ExecutionDiagnosisState::Completed
            }) =>
        {
            RestoreAdmission::RefuseCompletedWork
        }
        // Issue #4783 recurrence: Blocked is terminal even when it was not
        // an operator revocation. Recovery must be explicit, never startup.
        TerminalCloseEligibility::Ineligible(_)
            if facts.execution.as_ref().is_some_and(|execution| {
                execution.status == crate::cli::execution_state::ExecutionDiagnosisState::Blocked
            }) =>
        {
            RestoreAdmission::RefuseHeld("execution_blocked")
        }
        TerminalCloseEligibility::Ineligible(cause) => restore_admission_for_ineligible(cause),
    }
}

pub fn read_terminal_window_facts(
    session: &gwt_agent::Session,
    window_id: &str,
    window_status: WindowProcessStatus,
    project_root: &Path,
) -> TerminalWindowFacts {
    let monitor = session.linked_issue_number.and_then(|_| {
        load_terminal_monitor(&crate::scheduler_prefs_path_for_repo_path(project_root))
    });
    read_terminal_window_facts_with_monitor(session, window_id, window_status, monitor.as_ref())
}

pub fn load_terminal_monitor(prefs_path: &Path) -> Option<crate::SchedulerState> {
    crate::load_scheduler_prefs(prefs_path)
        .ok()
        .map(|prefs| crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs))
}

pub fn read_terminal_window_facts_with_monitor(
    session: &gwt_agent::Session,
    window_id: &str,
    window_status: WindowProcessStatus,
    monitor: Option<&crate::SchedulerState>,
) -> TerminalWindowFacts {
    let Some(issue_number) = session.linked_issue_number else {
        return TerminalWindowFacts {
            linked_issue: None,
            session_status: Some(session.status),
            window_status,
            execution: None,
            monitor: None,
        };
    };
    let mut execution = ExecutionTerminalFacts::from_diagnosis(
        &crate::cli::execution_state::diagnose_for_projection_with_session(
            &session.worktree_path,
            Some(&session.id),
            Some(session),
        ),
    );
    execution.session_matches_execution =
        execution.matches_completed_session(session, crate::cli::execution_state::load);
    let execution = Some(execution);
    let monitor =
        monitor.map(|monitor| MonitorTerminalFacts::from_monitor(monitor, issue_number, window_id));
    TerminalWindowFacts {
        linked_issue: Some(issue_number),
        session_status: Some(session.status),
        window_status,
        execution,
        monitor,
    }
}

pub fn restore_saved_session_work_terminality(
    session: &gwt_agent::Session,
    project_root: &Path,
    window_id: Option<&str>,
) -> RestoreAdmission {
    if session.linked_issue_number.is_none()
        || crate::pm_registry::registered_pm_worktree_authority(
            project_root,
            &session.id,
            &session.worktree_path,
        )
    {
        // The registered PM owns no implementation Work, even if an old link
        // remains. Unlinked manual launches likewise have no Work to inspect.
        // Keep the "everything the user did not explicitly close" rule.
        return RestoreAdmission::Admit;
    }
    let facts = read_terminal_window_facts(
        session,
        window_id.unwrap_or_default(),
        WindowProcessStatus::Stopped,
        project_root,
    );
    let admission = restore_admission_for_facts(&facts, window_id.is_some());
    if admission != RestoreAdmission::Admit {
        return admission;
    }
    // Work may already be Done while verification and delivery still keep
    // its execution Active. Selecting it would protect the old generation
    // from the reaper, then Resume would refuse and launch without authority.
    let project_state_root = session
        .project_state_root
        .as_deref()
        .unwrap_or(project_root);
    match crate::continuation_requires_new_session(project_state_root, session) {
        Ok(true) => RestoreAdmission::RefuseFreshSession,
        Ok(false) => admission,
        Err(_) => RestoreAdmission::RefuseUnprovable("work_authority_unreadable"),
    }
}

/// #3065: build the Workspace Resume context from the resumed branch's own
/// Work item. The repo-shared current projection (`current.json`) must NOT be
/// the source here: it carries the identity of whatever Work last wrote it,
/// and replaying that identity into a different Work's resume event is how
/// one Work's owner/title leaked into every other Workspace row. When no
/// Work item matches the container, the context is neutral — never the
/// shared identity.
pub fn workspace_resume_context_for_work_item(
    project_state_root: &Path,
    branch: Option<&str>,
    worktree_path: &Path,
) -> WorkspaceResumeContext {
    let item = gwt_core::workspace_projection::load_shared_workspace_work_items(project_state_root)
        .ok()
        .flatten()
        .and_then(|projection| {
            gwt_core::workspace_projection::find_work_item_for_container(
                &projection,
                project_state_root,
                branch,
                Some(worktree_path),
            )
            .cloned()
        });
    match item {
        Some(item) => WorkspaceResumeContext {
            title: super::workspace::non_empty_workspace_text(Some(&item.title)),
            owner: super::workspace::non_empty_workspace_text(item.owner.as_deref()),
            summary: super::workspace::non_empty_workspace_text(item.summary.as_deref())
                .or_else(|| super::workspace::non_empty_workspace_text(item.intent.as_deref())),
            next_action: item.latest_next_action().map(str::to_string),
        },
        None => WorkspaceResumeContext {
            title: None,
            owner: None,
            summary: None,
            next_action: None,
        },
    }
}

#[cfg(test)]
mod terminal_window_tests {
    use super::*;
    use crate::cli::execution_state::{ExecutionBindingState, ExecutionDiagnosisState};

    #[test]
    fn closed_bookkeeping_warning_preserves_live_and_untrusted_panes() {
        let original = TerminalWindowFacts {
            linked_issue: Some(42),
            session_status: Some(gwt_agent::AgentStatus::Idle),
            window_status: WindowProcessStatus::Idle,
            execution: Some(ExecutionTerminalFacts {
                status: ExecutionDiagnosisState::Completed,
                binding: ExecutionBindingState::Terminal,
                owner_number: Some(42),
                session_matches_execution: true,
                settlement_clear: false,
                settlement_warning_authorized: true,
                settlement_obligation_open: true,
                open_obligations: 0,
                launch_revoked: false,
            }),
            monitor: Some(MonitorTerminalFacts {
                issue_closed: true,
                ..Default::default()
            }),
        };
        assert_eq!(
            classify_terminal_window(&original),
            TerminalCloseEligibility::Eligible(TerminalCloseReason::ClosedIssueBookkeepingWarning)
        );

        let invalid: [fn(&mut TerminalWindowFacts); 9] = [
            |facts| facts.monitor.as_mut().unwrap().issue_closed = false,
            |facts| facts.window_status = WindowProcessStatus::Running,
            |facts| facts.session_status = Some(gwt_agent::AgentStatus::Running),
            |facts| facts.execution.as_mut().unwrap().session_matches_execution = false,
            |facts| facts.execution.as_mut().unwrap().owner_number = Some(7),
            |facts| {
                facts
                    .execution
                    .as_mut()
                    .unwrap()
                    .settlement_warning_authorized = false
            },
            |facts| facts.execution.as_mut().unwrap().open_obligations = 1,
            |facts| facts.execution.as_mut().unwrap().status = ExecutionDiagnosisState::Active,
            |facts| facts.execution.as_mut().unwrap().binding = ExecutionBindingState::Corrupt,
        ];
        for invalidate in invalid {
            let mut facts = original.clone();
            invalidate(&mut facts);
            assert!(
                matches!(
                    classify_terminal_window(&facts),
                    TerminalCloseEligibility::Ineligible(_)
                ),
                "{facts:?}"
            );
        }
    }
}

#[cfg(test)]
mod delivery_ack_tests {
    #[test]
    fn issue_5694_unknown_ack_publications_accept_only_exact_committed_identity() {
        use super::*;

        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let issue = 5694;
        let delivery_id = "launch:effect-5694";
        let window_id = "tab-1::agent-1";
        let materializer = "gui-5694";
        let pending = gwt::scheduler::PendingSchedulerLaunchDelivery {
            agent_member_id: None,
            dependency_observations: Vec::new(),
            issue_number: issue,
            delivery_id: delivery_id.into(),
            branch_name: "work/issue-5694".into(),
            linked_issue_kind: gwt::LinkedIssueKind::Issue,
            claim_id: "claim-5694".into(),
            claim_owner: "host/session".into(),
            environment_switch: None,
            materializer_id: Some(materializer.into()),
            materializer_pid: Some(std::process::id()),
            materializer_window_id: Some(window_id.into()),
            materialized_window_id: Some(window_id.into()),
            workspace_durable_window_id: Some(window_id.into()),
            launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::FreshRequired,
            created_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            requeue_reason: None,
            bundle: Vec::new(),
        };
        let prefs = gwt::SchedulerPrefs {
            pending_launch_deliveries: vec![pending],
            ..Default::default()
        };
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        gwt::save_scheduler_prefs(&prefs_path, &prefs).expect("committed delivery markers");
        let unknown = || SchedulerControlPublishError::OutcomeUnknown("ACK response lost".into());
        for workspace_durable in [false, true] {
            assert_eq!(
                super::scheduler_delivery_marker_result(
                    &repo,
                    issue,
                    delivery_id,
                    materializer,
                    window_id,
                    workspace_durable,
                    Err(unknown()),
                ),
                Ok(true),
                "a committed exact marker survives a lost daemon response"
            );
            assert_eq!(
                super::scheduler_delivery_marker_result(
                    &repo,
                    issue,
                    delivery_id,
                    "another-gui",
                    window_id,
                    workspace_durable,
                    Err(unknown()),
                ),
                Err(unknown()),
                "foreign materialization cannot resolve an unknown publication"
            );
        }
        let mut monitor = gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
        assert!(monitor.complete_active_launch_delivery(issue, window_id, Some(delivery_id)));
        let acknowledged = monitor.prefs();
        gwt::save_scheduler_prefs(&prefs_path, &acknowledged).expect("committed launch ACK");
        assert!(reconcile_delivery_ack_result(
            &repo,
            issue,
            window_id,
            delivery_id,
            Err((unknown(), "launch-succeeded")),
        )
        .expect("exact completed ACK resolves the lost response")
        .is_some());
        assert!(matches!(
            reconcile_delivery_ack_result(
                &repo,
                issue,
                "tab-1::another-pane",
                delivery_id,
                Err((unknown(), "launch-succeeded")),
            ),
            Err((
                SchedulerControlPublishError::OutcomeUnknown(_),
                "launch-succeeded"
            ))
        ));
        assert_eq!(
            gwt::load_scheduler_prefs(&prefs_path).expect("readback never mutates prefs"),
            acknowledged
        );
    }
}

use crate as gwt;
use crate::runtime_daemon_events::SchedulerControlPublishError;

#[derive(Clone, Default)]
pub struct LaunchDeliveryAckResult {
    pub monitor: Option<Box<gwt::SchedulerState>>,
    pub stale_window: Option<String>,
    pub semantic_receipt_settled: bool,
}

pub fn reconcile_delivery_ack_result(
    project_root: &Path,
    issue_number: u64,
    window_id: &str,
    delivery_id: &str,
    result: Result<Option<LaunchDeliveryAckResult>, (SchedulerControlPublishError, &'static str)>,
) -> Result<Option<LaunchDeliveryAckResult>, (SchedulerControlPublishError, &'static str)> {
    if !matches!(
        &result,
        Ok(None) | Err((SchedulerControlPublishError::OutcomeUnknown(_), _))
    ) {
        return result;
    }
    // A missing pending row alone cannot distinguish a consumed ACK from expiration.
    let prefs =
        match gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root)) {
            Ok(prefs) => prefs,
            Err(error) => {
                return if result.is_err() {
                    result
                } else {
                    Err((
                        SchedulerControlPublishError::OutcomeUnknown(format!(
                            "launch delivery ACK readback failed: {error}"
                        )),
                        "read-launch-delivery-ack",
                    ))
                };
            }
        };
    let already_applied = prefs
        .launch_confirmations
        .get(&issue_number)
        .is_some_and(|ack| {
            ack.window_id == window_id
                && ack.delivery_id.as_deref() == Some(delivery_id)
                && ack
                    .claim_id
                    .as_ref()
                    .is_some_and(|claim| prefs.launched_claims.get(&issue_number) == Some(claim))
        })
        && prefs.launch_bindings.get(window_id) == Some(&issue_number)
        && prefs.launched_issues.iter().any(|launched| {
            launched.issue_number == issue_number && launched.window_id == window_id
        })
        && !prefs.pending_launch_deliveries.iter().any(|delivery| {
            delivery.issue_number == issue_number && delivery.delivery_id == delivery_id
        });
    if already_applied {
        Ok(Some(LaunchDeliveryAckResult::default()))
    } else {
        result
    }
}

pub fn scheduler_delivery_marker_result(
    project_root: &Path,
    issue_number: u64,
    delivery_id: &str,
    materializer_id: &str,
    window_id: &str,
    workspace_durable: bool,
    publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
) -> Result<bool, gwt::runtime_daemon_events::SchedulerControlPublishError> {
    let unknown = match publication {
        Ok(()) => None,
        Err(
            error @ gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(_),
        ) => Some(error),
        Err(error) => return Err(error),
    };
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
        .map_err(|error| {
        unknown.clone().unwrap_or_else(|| {
            gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(format!(
                "launch delivery marker readback failed: {error}"
            ))
        })
    })?;
    let committed = scheduler_delivery_marker_matches(
        &prefs,
        issue_number,
        delivery_id,
        materializer_id,
        window_id,
        workspace_durable,
    );
    // Only exact committed ownership resolves an ambiguous response. Keep
    // an unproven outcome unknown so the ACK handler cannot close the pane.
    match (committed, unknown) {
        (false, Some(error)) => Err(error),
        _ => Ok(committed),
    }
}

pub(super) fn scheduler_delivery_marker_matches(
    prefs: &crate::SchedulerPrefs,
    issue_number: u64,
    delivery_id: &str,
    materializer_id: &str,
    window_id: &str,
    workspace_durable: bool,
) -> bool {
    prefs.pending_launch_deliveries.iter().any(|delivery| {
        let marker = if workspace_durable {
            delivery.workspace_durable_window_id.as_deref()
        } else {
            delivery.materialized_window_id.as_deref()
        };
        delivery.issue_number == issue_number
            && delivery.delivery_id == delivery_id
            && delivery.materializer_id.as_deref() == Some(materializer_id)
            && delivery.materializer_pid == Some(std::process::id())
            && delivery.materializer_window_id.as_deref() == Some(window_id)
            && delivery.materialized_window_id.as_deref() == Some(window_id)
            && marker == Some(window_id)
    })
}

#[cfg(test)]
mod issue_branch_link_tests {
    use super::*;

    #[test]
    fn launches_at_the_same_time_all_keep_their_branch_link() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            &["init", "-q"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/links.git",
            ][..],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success());
        }
        let cache = temp.path().join("cache");
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for launch in 0..8_u64 {
                let (repo, cache, start) = (&repo, &cache, &start);
                scope.spawn(move || {
                    start.wait();
                    for step in 0..10 {
                        let issue = launch * 10 + step + 1;
                        record_issue_branch_link_with_cache_dir(
                            repo,
                            &format!("work/issue-{issue}"),
                            issue,
                            cache,
                        )
                        .unwrap();
                    }
                });
            }
        });
        let hash = crate::index_worker::detect_repo_hash(&repo).unwrap();
        let store: IssueBranchLinkStore = serde_json::from_slice(
            &std::fs::read(
                cache
                    .join("issue-links")
                    .join(format!("{}.json", hash.as_str())),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(store.branches.len(), 80);
    }
}

#[cfg(test)]
mod owner_admission_tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    #[test]
    fn automatic_pm_restore_waits_for_census_before_retrying_the_same_reservation() {
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + std::time::Duration::from_secs(5),
        );
        let current = AtomicBool::new(true);
        let mut attempts = 0;
        let result = reserve_after_census(true, &current, || {
            attempts += 1;
            if attempts == 1 {
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "Machine Agent census is uncertain; wait for its next observation",
                ))
            } else {
                Ok("same reservation")
            }
        });
        assert_eq!(result.unwrap(), "same reservation");
        assert_eq!(attempts, 2);
    }

    #[test]
    fn automatic_member_restore_waits_for_census_and_keeps_other_refusals() {
        const UNCERTAIN: &str = "Machine Agent census is uncertain; wait for its next observation";
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + std::time::Duration::from_secs(5),
        );
        let current = AtomicBool::new(true);
        let mut attempts = 0;
        let result = reserve_member_after_census(true, &current, || {
            attempts += 1;
            if attempts == 1 {
                Err(UNCERTAIN.to_string())
            } else {
                Ok("same reservation")
            }
        });
        assert_eq!(result, Ok("same reservation"));
        assert_eq!(attempts, 2);

        for (automatic, message) in [
            (false, UNCERTAIN),
            (true, "Exact restored Session is unavailable"),
        ] {
            let mut attempts = 0;
            let result: Result<(), String> =
                reserve_member_after_census(automatic, &current, || {
                    attempts += 1;
                    Err(message.to_string())
                });
            assert_eq!(result, Err(message.to_string()));
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn pm_census_wait_preserves_manual_other_error_and_cancellation_boundaries() {
        let current = AtomicBool::new(true);
        for (automatic, with_deadline, message) in [
            (
                true,
                true,
                "Machine Agent capacity is occupied; wait for an exact slot to be released",
            ),
            (
                false,
                true,
                "Machine Agent census is uncertain; wait for its next observation",
            ),
            (
                true,
                false,
                "Machine Agent census is uncertain; wait for its next observation",
            ),
        ] {
            let _deadline = with_deadline.then(|| {
                gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    gwt_core::operation_deadline::now() + std::time::Duration::from_secs(5),
                )
            });
            let mut attempts = 0;
            let result: std::io::Result<()> = reserve_after_census(automatic, &current, || {
                attempts += 1;
                Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, message))
            });
            assert_eq!(result.unwrap_err().to_string(), message);
            assert_eq!(
                attempts, 1,
                "no deadline or nonautomatic refusal is not retried"
            );
        }
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + std::time::Duration::from_secs(5),
        );
        let mut attempts = 0;
        let cancelled: std::io::Result<()> = reserve_after_census(true, &current, || {
            attempts += 1;
            current.store(false, Ordering::Release);
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Machine Agent census is uncertain; wait for its next observation",
            ))
        });
        assert_eq!(
            cancelled.unwrap_err().kind(),
            std::io::ErrorKind::Interrupted
        );
        assert_eq!(attempts, 1);
        current.store(true, Ordering::Release);
        let _expired = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now(),
        );
        let mut attempts = 0;
        let expired: std::io::Result<()> = reserve_after_census(true, &current, || {
            attempts += 1;
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Machine Agent census is uncertain; wait for its next observation",
            ))
        });
        assert!(expired.is_err());
        assert_eq!(attempts, 0, "an elapsed deadline cannot be extended");
    }

    /// Issue #7647 AC-3: a registered agent starts with the project's
    /// environment, not the tool saved with it, at the Issue's level and
    /// reasoning (Issue #9052).
    #[test]
    fn owner_admits_a_registered_agent_on_the_project_environment() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/fixture.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let id = roster.members[0].agent_member_id.clone();
        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::SetTraits {
                member_id: id.clone(),
                traits: crate::agent_names::AgentTraits {
                    proficiency: Some(crate::agent_names::Proficiency::Level1),
                    reasoning_level: Some(crate::agent_names::TraitReasoningLevel::Low),
                    ..Default::default()
                },
            },
            Some(roster.revision),
        )
        .unwrap();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            prefs.set_launch_profile_pool(vec![serde_json::from_value(serde_json::json!({
                "agent_id":"codex", "agent_member_id":id, "model":"codex-only-model"
            }))
            .unwrap()]);
            prefs.execution_environments = vec![crate::ProjectExecutionEnvironment {
                environment_id: "claude".into(),
                tool: "claude".into(),
                ..Default::default()
            }];
            let work = serde_json::json!({"level": "level_2", "reasoning": "high"});
            prefs
                .set_issue_work_settings(
                    43,
                    serde_json::from_value(work).unwrap(),
                    crate::scheduler::WorkSettingsAuthor::Pm,
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
        let roots = || Ok(vec![root.clone()]);
        let known = std::collections::HashSet::new();
        let runtime_handles = std::collections::HashMap::new();
        let admit = |runs_on: gwt_agent::LaunchRuntimeTarget, member: bool, admitted: bool| {
            let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
            let candidate = prefs.registered_launch_profiles_for_issue(43)[0].clone();
            assert_eq!(candidate.agent_id, "claude");
            assert_eq!(candidate.agent_member_id.as_deref(), Some(id.as_str()));
            let started =
                crate::execution_environments::candidate_as_started(&prefs, candidate, Some(43));
            assert_eq!(
                started.reasoning.as_deref(),
                Some("high"),
                "the Issue decides"
            );
            let (model, reasoning) =
                crate::launch_wizard::default_launch_tuning("claude", started.model.as_deref());
            let mut builder = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode)
                .working_dir(&root)
                .runtime_target(runs_on)
                .skip_permissions(started.skip_permissions);
            if let Some(model) = started.model.or(model) {
                builder = builder.model(model);
            }
            if let Some(reasoning) = started.reasoning.or(reasoning) {
                builder = builder.reasoning_level(reasoning);
            }
            let mut config = builder.build();
            config.branch = Some("work/issue-43".into());
            let result = prepare_owner_agent_admission(
                OwnerAgentAdmissionInput {
                    project_root: &root,
                    sessions_dir: &sessions,
                    issue_link_cache_dir: temp.path(),
                    window_id: "pane",
                    materializer_id: "test",
                    load_host_project_roots: &roots,
                    snapshot: crate::SchedulerWindowSnapshot {
                        project_tab_id: "tab".into(),
                        observed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                        windows: vec![],
                    },
                    snapshot_tabs: Default::default(),
                    runtime_handles: &runtime_handles,
                    known_names: &known,
                    metadata: OwnerLaunchMetadata {
                        selected_agent_member_id: member.then(|| id.clone()),
                        launch_feedback_context: Some(LaunchFeedbackContext {
                            client_id: "test".into(),
                            title: "test".into(),
                            scheduler_issue_number: Some(43),
                            scheduler_delivery_id: None,
                            scheduler_project_root: Some(root.clone()),
                            scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
                            scheduler_autonomous_handoff: None,
                            scheduler_autonomous_submit_started: false,
                            scheduler_review_dispatch: false,
                            pending_review_dispatch: None,
                        }),
                        ..Default::default()
                    },
                    is_continue_work: false,
                    restore_source: None,
                },
                &mut config,
            );
            if !admitted {
                assert!(
                    matches!(result, Err(ref error) if error.contains("changed") || error.contains(SCHEDULER_SPAWN_ADMISSION_STALE)),
                    "{:?}",
                    result.err()
                );
                return;
            }
            assert!(
                result.is_ok(),
                "on {runs_on:?}: the environment's tool must be admitted: {:?}",
                result.err()
            );
            assert_eq!(config.env_vars.get("GWT_AGENT_MEMBER_ID"), Some(&id));
            // Issue #9052: the Session keeps which level chose its model.
            assert_eq!(config.model.as_deref(), Some("opus"));
            config.place_once = !member;
            let session = crate::session_launch::initialize_launch_session(&root, &root, &config);
            assert_eq!(session.place_once, !member);
            assert_eq!(
                session.model_rank,
                crate::launch_wizard::model_ranks::rank_record(
                    "claude",
                    crate::agent_names::Proficiency::Level2,
                    Some("opus")
                )
                .map(|record| record.rank)
            );
            assert!(session.model_rank.is_some());
            assert_eq!(session.model_substitution, None);
            let reservation = config.env_vars.remove("GWT_AGENT_RESERVATION_ID").unwrap();
            crate::agent_names::release_project_member(&root, &sessions, &id, &reservation)
                .unwrap();
        };
        use gwt_agent::LaunchRuntimeTarget::{Docker, Host};
        admit(Host, true, true);
        // Issue #4777 AC-RUN3: an environment is shared by every project, so
        // one set to Docker starts on the host where a project has no Docker.
        crate::execution_environments::mutate(|store| {
            store.register_account("claude");
            store.environments[0].runtime.runtime_target = Some(Docker);
            Ok(())
        })
        .unwrap();
        admit(Host, true, true);
        std::fs::write(
            root.join("docker-compose.yml"),
            "services:\n  app:\n    image: alpine\n",
        )
        .unwrap();
        admit(Docker, true, true);
        admit(Host, true, false);
        // launch-wizard FR-193: "Launch now" takes no place by itself, so a
        // person can start the queue's work here this once.
        admit(Host, false, true);
    }

    /// Issue #7628 AC-1/AC-2: the wizard guard sees only bound panes on the
    /// current tab, so answered handoff, successor-after-Completed and
    /// requeue-after-PR launches reached the owner admission with an empty
    /// canvas while a Session still ran in the worktree. The shared admission
    /// now holds every such Monitor launch on the process census.
    #[test]
    fn issue_7628_live_worktree_session_holds_every_monitor_launch_route() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/fixture.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let id = roster.members[0].agent_member_id.clone();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            let profile = serde_json::from_value(serde_json::json!({"agent_id":"codex", "agent_member_id":id, "model":"m", "reasoning":"high"})).unwrap();
            prefs.set_launch_profile_pool(vec![profile]);
            Ok(())
        })
        .unwrap();
        let roots = || Ok(vec![root.clone()]);
        let known = std::collections::HashSet::new();
        let runtime_handles = std::collections::HashMap::new();
        // Fresh covers wizard, successor and requeue; Resume is the answered
        // handoff relaunch. None of them has a bound pane on this canvas.
        let admit = |mode: gwt_agent::SessionMode| {
            let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
                .working_dir(&root)
                .model("gpt-6.1-sol")
                .reasoning_level("medium")
                .build();
            config.branch = Some("work/issue-43".into());
            let result = prepare_owner_agent_admission(
                OwnerAgentAdmissionInput {
                    project_root: &root,
                    sessions_dir: &sessions,
                    issue_link_cache_dir: temp.path(),
                    window_id: "pane",
                    materializer_id: "test",
                    load_host_project_roots: &roots,
                    snapshot: crate::SchedulerWindowSnapshot {
                        project_tab_id: "tab".into(),
                        observed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                        windows: vec![],
                    },
                    snapshot_tabs: Default::default(),
                    runtime_handles: &runtime_handles,
                    known_names: &known,
                    metadata: OwnerLaunchMetadata {
                        selected_agent_member_id: Some(id.clone()),
                        launch_feedback_context: Some(LaunchFeedbackContext {
                            client_id: "test".into(),
                            title: "test".into(),
                            scheduler_issue_number: Some(43),
                            scheduler_delivery_id: None,
                            scheduler_project_root: Some(root.clone()),
                            scheduler_session_mode: Some(mode),
                            scheduler_autonomous_handoff: None,
                            scheduler_autonomous_submit_started: false,
                            scheduler_review_dispatch: false,
                            pending_review_dispatch: None,
                        }),
                        ..Default::default()
                    },
                    is_continue_work: false,
                    restore_source: None,
                },
                &mut config,
            );
            if result.is_ok() {
                let reservation = config.env_vars.remove("GWT_AGENT_RESERVATION_ID").unwrap();
                crate::agent_names::release_project_member(&root, &sessions, &id, &reservation)
                    .unwrap();
            }
            result.err()
        };
        assert_eq!(admit(gwt_agent::SessionMode::Normal), None);

        let mut holder = gwt_agent::Session::new(&root, "work/issue-43", gwt_agent::AgentId::Codex);
        holder.id = "holder".into();
        holder.project_state_root = Some(root.clone());
        holder.linked_issue_number = Some(43);
        holder.save(&sessions).unwrap();
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        runtime.child_pid = Some(std::process::id());
        runtime.child_started_at = crate::process::host_process_start_time(std::process::id());
        runtime
            .save(&gwt_agent::runtime_state_path_for_pid(
                &sessions,
                2_000_000_000,
                "holder",
            ))
            .unwrap();
        for mode in [
            gwt_agent::SessionMode::Normal,
            gwt_agent::SessionMode::Resume,
        ] {
            let refusal = admit(mode).expect("a live worktree Session must hold the launch");
            assert!(
                crate::scheduler::is_monitor_spawn_hold_refusal(&refusal)
                    && refusal.contains("holder"),
                "{mode:?}: {refusal}"
            );
        }
    }

    /// Issue #7859: a member with no saved profile of its own is selected from
    /// the project's environment with the tool's defaults. The owner re-check
    /// must resolve the same profile, not borrow the settings of whichever
    /// member's profile is saved first — that made every launch of such a
    /// member fail as "Issues spawn admission changed", forever.
    #[test]
    fn owner_admits_a_member_selected_without_its_own_saved_profile() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/fixture.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let member = roster.members[0].clone();
        let id = member.agent_member_id.clone();
        let tool = member.agent_id.clone().unwrap_or_else(|| "codex".into());
        let added = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                agent_id: None,
                name: Some("Cedar".into()),
            },
            Some(roster.revision),
        )
        .unwrap();
        let other_id = added
            .members
            .iter()
            .find(|candidate| candidate.name == "Cedar")
            .expect("second member")
            .agent_member_id
            .clone();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            // Another member's saved profile heads the list and differs from
            // the tool's defaults; the selected member has none of its own.
            let other = serde_json::from_value(serde_json::json!({
                "agent_id": tool, "agent_member_id": other_id,
                "model": "other-model", "reasoning": "low", "skip_permissions": true,
            }))
            .unwrap();
            prefs.set_launch_profile_pool(vec![other]);
            prefs.execution_environments = vec![crate::ProjectExecutionEnvironment {
                environment_id: tool.clone(),
                tool: tool.clone(),
                ..Default::default()
            }];
            Ok(())
        })
        .unwrap();
        let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
        // The launch Issues selects for this member.
        let selected = prefs
            .member_launch_candidate(&id, Some(44))
            .expect("the member is selectable on the project environment");
        assert!(
            !selected.skip_permissions,
            "selected with the tool's defaults"
        );
        let selected =
            crate::execution_environments::candidate_as_started(&prefs, selected, Some(44));
        let agent = gwt_agent::resolve_agent_id(&selected.agent_id).expect("registered tool");
        let (default_model, default_reasoning) = crate::launch_wizard::default_launch_tuning(
            &selected.agent_id,
            selected.model.as_deref(),
        );
        let mut builder = gwt_agent::AgentLaunchBuilder::new(agent)
            .working_dir(&root)
            .runtime_target(selected.runtime_target)
            .codex_speed(selected.codex_speed)
            .skip_permissions(selected.skip_permissions);
        if let Some(model) = selected.model.clone().or(default_model) {
            builder = builder.model(model);
        }
        if let Some(reasoning) = selected.reasoning.clone().or(default_reasoning) {
            builder = builder.reasoning_level(reasoning);
        }
        let mut config = builder.build();
        config.branch = Some("work/issue-44".into());
        let feedback = LaunchFeedbackContext {
            client_id: "test".into(),
            title: "test".into(),
            scheduler_issue_number: Some(44),
            scheduler_delivery_id: None,
            scheduler_project_root: Some(root.clone()),
            scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
            scheduler_autonomous_handoff: None,
            scheduler_autonomous_submit_started: false,
            scheduler_review_dispatch: false,
            pending_review_dispatch: None,
        };
        let roots = || Ok(vec![root.clone()]);
        let known = std::collections::HashSet::new();
        let runtime_handles = std::collections::HashMap::new();
        let input = OwnerAgentAdmissionInput {
            project_root: &root,
            sessions_dir: &sessions,
            issue_link_cache_dir: temp.path(),
            window_id: "pane",
            materializer_id: "test",
            load_host_project_roots: &roots,
            snapshot: crate::SchedulerWindowSnapshot {
                project_tab_id: "tab".into(),
                observed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                windows: vec![],
            },
            snapshot_tabs: Default::default(),
            runtime_handles: &runtime_handles,
            known_names: &known,
            metadata: OwnerLaunchMetadata {
                selected_agent_member_id: Some(id.clone()),
                launch_feedback_context: Some(feedback),
                ..Default::default()
            },
            is_continue_work: false,
            restore_source: None,
        };
        let result = prepare_owner_agent_admission(input, &mut config);
        assert!(
            result.is_ok(),
            "the launch Issues selected must pass the owner re-check: {:?}",
            result.err()
        );
    }

    /// The boost specification, AC-007 and AC-008, with this computer's own
    /// files: what the choice raised passes the check of the owner, starts on
    /// the account that the person said yes to, and is refused once the boost
    /// is over.
    #[test]
    fn a_boosted_start_passes_the_owner_while_the_boost_runs() {
        use gwt_core::{
            boost::{boost_record_path, Boost, BoostEnd, BoostReason, BoostRecord, BoostScope},
            timestamp::UtcTimestamp,
            usage::{
                codex, snapshot_store, CodexCredits, ProviderUsage, UsageProvider, UsageState,
                UsageWindow, WindowKind,
            },
        };
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/fixture.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let codex_home = temp.path().join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        let plan = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"sample","account_id":"a"}}"#;
        std::fs::write(codex_home.join("auth.json"), plan).unwrap();
        crate::execution_environments::mutate(|store| {
            store.register_account("claude");
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let id = roster.members[0].agent_member_id.clone();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            prefs.execution_environments = ["claude", "codex"]
                .map(|tool| crate::ProjectExecutionEnvironment {
                    environment_id: tool.into(),
                    tool: tool.into(),
                    ..Default::default()
                })
                .to_vec();
            Ok(())
        })
        .unwrap();
        let now = UtcTimestamp::now();
        let after = |hours| now.checked_add(time::Duration::hours(hours)).unwrap();
        let identity = codex::read_auth_account_identity(&codex_home);
        let row = ProviderUsage {
            pool_account_id: Some("codex".into()),
            account_id: identity.clone(),
            windows: vec![UsageWindow::new(WindowKind::Weekly, 50.0, Some(after(9)))],
            credits: Some(CodexCredits::default()),
            fetched_at: Some(now),
            ..ProviderUsage::degraded(UsageProvider::Codex, UsageState::Ok)
        };
        let snapshot = snapshot_store::provider_usage_snapshot_path();
        snapshot_store::write_provider_usage_snapshot(&snapshot, &[row], now).unwrap();
        let boost = Boost {
            id: "boost-a".into(),
            project_key: gwt_core::project_execution_policy::project_key(&root),
            decision_id: "a".into(),
            reason: BoostReason::Spare,
            scope: BoostScope::Queue,
            provider: UsageProvider::Codex,
            account: "codex".into(),
            identity: identity.unwrap(),
            started_at: now,
            ends_at: after(3),
            week_percent_at_start: 50.0,
            week_resets_at: after(9),
            budget_percent: 15.0,
            left_out: Vec::new(),
            ended: None,
        };
        BoostRecord::start(&boost_record_path(), boost).unwrap();

        let mut prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
        let usual = prefs.clone();
        prefs.take_up_boost(&root, 44);
        assert!(prefs.boosted.is_some(), "it runs for this task");
        let on = |prefs: &crate::SchedulerPrefs| {
            let candidate = prefs
                .member_launch_candidate_with_tool_filter(&id, Some(44), |_| true)
                .unwrap();
            crate::execution_environments::candidate_as_started(prefs, candidate, Some(44))
        };
        let selected = on(&prefs);
        assert_eq!(selected.agent_id, "codex");
        assert_ne!(selected, on(&usual));
        let build = || {
            let mut builder = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
                .working_dir(&root)
                .runtime_target(selected.runtime_target)
                .codex_speed(selected.codex_speed)
                .skip_permissions(selected.skip_permissions);
            if let Some(model) = selected.model.clone() {
                builder = builder.model(model);
            }
            if let Some(reasoning) = selected.reasoning.clone() {
                builder = builder.reasoning_level(reasoning);
            }
            let mut config = builder.build();
            config.branch = Some("work/issue-44".into());
            config.launch_route = gwt_agent::LaunchRoute::Autonomous;
            config
        };
        let roots = || Ok(vec![root.clone()]);
        let known = std::collections::HashSet::new();
        let runtime_handles = std::collections::HashMap::new();
        let admit = |config: &mut gwt_agent::LaunchConfig| {
            prepare_owner_agent_admission(
                OwnerAgentAdmissionInput {
                    project_root: &root,
                    sessions_dir: &sessions,
                    issue_link_cache_dir: temp.path(),
                    window_id: "pane",
                    materializer_id: "test",
                    load_host_project_roots: &roots,
                    snapshot: crate::SchedulerWindowSnapshot {
                        project_tab_id: "tab".into(),
                        observed_at: now.to_rfc3339(),
                        windows: vec![],
                    },
                    snapshot_tabs: Default::default(),
                    runtime_handles: &runtime_handles,
                    known_names: &known,
                    metadata: OwnerLaunchMetadata {
                        selected_agent_member_id: Some(id.clone()),
                        launch_feedback_context: Some(LaunchFeedbackContext {
                            client_id: "test".into(),
                            title: "test".into(),
                            scheduler_issue_number: Some(44),
                            scheduler_delivery_id: None,
                            scheduler_project_root: Some(root.clone()),
                            scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
                            scheduler_autonomous_handoff: None,
                            scheduler_autonomous_submit_started: false,
                            scheduler_review_dispatch: false,
                            pending_review_dispatch: None,
                        }),
                        ..Default::default()
                    },
                    is_continue_work: false,
                    restore_source: None,
                },
                config,
            )
            .map(|_| ())
        };
        BoostRecord::leave_out(&boost_record_path(), "boost-a", 45).unwrap();

        let mut config = build();
        admit(&mut config).unwrap();
        assert_eq!(config.boost.as_ref().unwrap().account, "codex");
        let launch = |config: &mut gwt_agent::LaunchConfig| {
            crate::account_switch::pool_account_for_launch(config, Some(&root), None, &root, |_| {})
        };
        let started = launch(&mut config).unwrap().unwrap();
        assert_eq!(started.account.account_id, "codex");

        // What was right when it was chosen is asked again, up to the start.
        BoostRecord::end(&boost_record_path(), "boost-a", BoostEnd::Person, now, None).unwrap();
        assert_eq!(
            launch(&mut config).err().as_deref(),
            Some(SCHEDULER_SPAWN_ADMISSION_STALE)
        );
        assert_eq!(
            admit(&mut build()).err().as_deref(),
            Some(SCHEDULER_SPAWN_ADMISSION_STALE)
        );
        // The next choice is the usual one, and all of it was read anew, as by
        // a gwt that was opened again.
        let mut after_it = crate::load_scheduler_prefs(&prefs_path).unwrap();
        after_it.take_up_boost(&root, 44);
        assert_eq!(after_it.boosted, None);
        assert_eq!(on(&after_it), on(&usual));
    }

    #[test]
    fn owner_rejects_stale_fresh_selected_member_tuning() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/fixture.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let id = roster.members[0].agent_member_id.clone();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            let profile = serde_json::from_value(serde_json::json!({"agent_id":"codex", "agent_member_id":id, "model":"saved-model", "reasoning":"low"})).unwrap();
            prefs.set_launch_profile_pool(vec![profile]);
            Ok(())
        }).unwrap();
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&root)
            .model("gpt-6.1-sol")
            .reasoning_level("medium")
            .build();
        config.branch = Some("work/issue-43".into());
        let feedback = LaunchFeedbackContext {
            client_id: "test".into(),
            title: "test".into(),
            scheduler_issue_number: Some(43),
            scheduler_delivery_id: None,
            scheduler_project_root: Some(root.clone()),
            scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
            scheduler_autonomous_handoff: None,
            scheduler_autonomous_submit_started: false,
            scheduler_review_dispatch: false,
            pending_review_dispatch: None,
        };
        let roots = || Ok(vec![root.clone()]);
        let known = std::collections::HashSet::new();
        let runtime_handles = std::collections::HashMap::new();
        let make_input = || OwnerAgentAdmissionInput {
            project_root: &root,
            sessions_dir: &sessions,
            issue_link_cache_dir: temp.path(),
            window_id: "pane",
            materializer_id: "test",
            load_host_project_roots: &roots,
            snapshot: crate::SchedulerWindowSnapshot {
                project_tab_id: "tab".into(),
                observed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                windows: vec![],
            },
            snapshot_tabs: Default::default(),
            runtime_handles: &runtime_handles,
            known_names: &known,
            metadata: OwnerLaunchMetadata {
                selected_agent_member_id: Some(id.clone()),
                launch_feedback_context: Some(feedback.clone()),
                ..Default::default()
            },
            is_continue_work: false,
            restore_source: None,
        };
        let result = prepare_owner_agent_admission(make_input(), &mut config);
        assert!(
            result.is_ok(),
            "matching selection must be admitted: {:?}",
            result.err()
        );
        let reservation = config.env_vars.remove("GWT_AGENT_RESERVATION_ID").unwrap();
        crate::agent_names::release_project_member(&root, &sessions, &id, &reservation).unwrap();
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            // The Issue decides, not what is saved with the agent.
            let work = serde_json::json!({"level": "level_1", "reasoning": "high"});
            prefs
                .set_issue_work_settings(
                    43,
                    serde_json::from_value(work).unwrap(),
                    crate::scheduler::WorkSettingsAuthor::Pm,
                )
                .map_err(std::io::Error::other)
        })
        .unwrap();
        let mut stale = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&root)
            .model("gpt-6.1-sol")
            .reasoning_level("medium")
            .build();
        stale.branch = Some("work/issue-43".into());
        let result = prepare_owner_agent_admission(make_input(), &mut stale);
        assert!(
            matches!(result, Err(ref error) if error.contains(SCHEDULER_SPAWN_ADMISSION_STALE)),
            "stale selected tuning must be rejected before allocation: {:?}",
            result.err()
        );
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            prefs.priority_order = vec![7];
            Ok(())
        })
        .unwrap();
        let mut fresh = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&root)
            .model("gpt-6.1-terra")
            .reasoning_level("high")
            .build();
        fresh.branch = Some("work/issue-43".into());
        let result = prepare_owner_agent_admission(make_input(), &mut fresh);
        assert!(
            result.is_ok(),
            "fresh preparation must admit matching tuning despite unrelated revision: {:?}",
            result.err()
        );
        let reservation = fresh.env_vars.remove("GWT_AGENT_RESERVATION_ID").unwrap();
        crate::agent_names::release_project_member(&root, &sessions, &id, &reservation).unwrap();
        let mut stale_speed = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&root)
            .model("gpt-6.1-terra")
            .reasoning_level("high")
            .codex_speed(gwt_agent::CodexSpeed::Ultrafast)
            .build();
        stale_speed.branch = Some("work/issue-43".into());
        assert!(
            matches!(
                prepare_owner_agent_admission(make_input(), &mut stale_speed),
                Err(ref error) if error.contains(SCHEDULER_SPAWN_ADMISSION_STALE)
            ),
            "a stale selected member speed must be rejected before allocation"
        );
        let mut stale_permissions = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&root)
            .model("gpt-6.1-terra")
            .reasoning_level("high")
            .skip_permissions(true)
            .build();
        stale_permissions.branch = Some("work/issue-43".into());
        assert!(
            matches!(prepare_owner_agent_admission(make_input(), &mut stale_permissions),
                Err(ref error) if error.contains(SCHEDULER_SPAWN_ADMISSION_STALE)),
            "changed launch permissions must be rejected before allocation"
        );
        for (runtime, skip) in [
            (gwt_agent::LaunchRuntimeTarget::Host, false),
            (gwt_agent::LaunchRuntimeTarget::Docker, true),
        ] {
            let core = crate::agent_registry::SessionMemberSnapshot::load()
                .unwrap()
                .implementation_core(&id)
                .unwrap();
            let tuning = serde_json::from_value(serde_json::json!({"member_id":id,
                "model":"new-model", "reasoning":"medium", "runtime_target":runtime,
                "expected_core_revision":core.1}))
            .unwrap();
            assert!(crate::agent_registry::set_member_tuning(&tuning)
                .error
                .is_none());
            crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
                let mut profiles = prefs.launch_profile_pool();
                profiles[0].skip_permissions = skip;
                prefs.set_launch_profile_pool(profiles);
                Ok(())
            })
            .unwrap();
            let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
            let profile = crate::agent_registry::member_profile(&prefs, &id).unwrap();
            let mut configured = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
                .working_dir(&root)
                .model("gpt-6.1-terra")
                .reasoning_level("high")
                .runtime_target(profile.runtime_target)
                .skip_permissions(profile.skip_permissions)
                .build();
            configured.branch = Some("work/issue-43".into());
            assert_eq!(configured.runtime_target, runtime);
            assert_eq!(configured.args.iter().any(|arg| arg == "--yolo"), skip);
            let result = prepare_owner_agent_admission(make_input(), &mut configured);
            assert!(
                result.is_ok(),
                "fresh saved runtime and permissions must be admitted: {:?}",
                result.err()
            );
            let reservation = configured
                .env_vars
                .remove("GWT_AGENT_RESERVATION_ID")
                .unwrap();
            crate::agent_names::release_project_member(&root, &sessions, &id, &reservation)
                .unwrap();
        }
        // Unspecified saved tuning must match the effective values produced by
        // the same wizard used for a fresh Monitor launch.
        for agent_id in [gwt_agent::AgentId::Codex, gwt_agent::AgentId::ClaudeCode] {
            let roster = crate::agent_names::mutate_project_roster(
                &root,
                &sessions,
                crate::agent_names::AgentRosterAction::Add {
                    model: None,
                    reasoning: None,
                    pm_eligible: false,
                    name: None,
                    agent_id: Some(agent_id.command().into()),
                },
                None,
            )
            .unwrap();
            let member_id = roster.members.last().unwrap().agent_member_id.clone();
            let mut profile: crate::SchedulerLaunchProfile = serde_json::from_value(
                serde_json::json!({"agent_id":agent_id.command(), "agent_member_id":member_id}),
            )
            .unwrap();
            if agent_id == gwt_agent::AgentId::Codex {
                profile.fast_mode = true;
                profile.codex_speed = gwt_agent::CodexSpeed::Fast;
            }
            crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
                prefs.set_launch_profile_pool(vec![profile.clone()]);
                Ok(())
            })
            .unwrap();
            let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
            let profile =
                crate::execution_environments::candidate_as_started(&prefs, profile, Some(43));
            let context = crate::LaunchWizardContext {
                selected_branch: crate::BranchListEntry {
                    name: "work/issue-43".into(),
                    scope: crate::BranchScope::Local,
                    is_head: false,
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                    last_commit_date: None,
                    cleanup_ready: true,
                    cleanup: Default::default(),
                    resume: crate::BranchResumeInfo::unavailable(),
                    start_work_eligibility: None,
                },
                normalized_branch_name: "work/issue-43".into(),
                worktree_path: Some(root.clone()),
                quick_start_root: root.clone(),
                live_sessions: vec![],
                docker_context: None,
                docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
                linked_issue_number: None,
                linked_issue_kind: None,
                ultracode_supported: false,
                claude_workflows_enabled: false,
            };
            let mut wizard = crate::LaunchWizardState::open_with_previous_profile(
                context,
                vec![crate::AgentOption {
                    id: agent_id.command().into(),
                    name: agent_id.display_name().into(),
                    available: true,
                    installed_version: None,
                    custom_agent: None,
                }],
                vec![],
                Some(profile.into()),
            );
            wizard.use_profile_launch_preferences();
            let mut defaults = wizard.build_launch_config().unwrap();
            assert!(defaults.reasoning_level.is_some());
            if agent_id == gwt_agent::AgentId::Codex {
                assert!(!defaults.fast_mode);
                assert!(!defaults.codex_fast_mode);
                assert_eq!(defaults.codex_speed, gwt_agent::CodexSpeed::Fast);
            }
            let mut input = make_input();
            input.metadata.selected_agent_member_id = Some(member_id.clone());
            let result = prepare_owner_agent_admission(input, &mut defaults);
            assert!(
                result.is_ok(),
                "unchanged {agent_id:?} defaults must be admitted: {:?}",
                result.err()
            );
            let reservation = defaults
                .env_vars
                .remove("GWT_AGENT_RESERVATION_ID")
                .unwrap();
            crate::agent_names::release_project_member(&root, &sessions, &member_id, &reservation)
                .unwrap();
        }
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                name: None,
                agent_id: Some("grok".into()),
            },
            None,
        )
        .unwrap();
        let grok_id = roster.members.last().unwrap().agent_member_id.clone();
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            let profile = serde_json::from_value(serde_json::json!({"agent_id":"grok", "agent_member_id":grok_id, "model":"  grok-model  ", "reasoning":"auto"})).unwrap();
            prefs.set_launch_profile_pool(vec![profile]);
            let small = serde_json::from_value(serde_json::json!({"level":"level_1"})).unwrap();
            prefs.set_issue_work_settings(43, small, crate::WorkSettingsAuthor::Pm).unwrap();
            Ok(())
        }).unwrap();
        let mut grok = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::GrokBuild)
            .working_dir(&root)
            .model("grok-4.7")
            .reasoning_level("high")
            .build();
        grok.branch = Some("work/issue-43".into());
        let mut input = make_input();
        input.metadata.selected_agent_member_id = Some(grok_id);
        let result = prepare_owner_agent_admission(input, &mut grok);
        assert!(
            result.is_ok(),
            "the level's model starts, not a saved one: {:?}",
            result.err()
        );
    }

    #[test]
    fn owner_preserves_exact_session_after_future_provider_change() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let member = crate::agent_names::reserve_project_member(
            &root, &sessions, "original", None, None, None, None,
        )
        .unwrap();
        let mut source = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
        source.agent_member_id = Some(member.agent_member_id.clone());
        source.agent_name = Some(member.name.clone());
        source.agent_session_id = Some("original-native".into());
        source.update_status(gwt_agent::AgentStatus::Stopped);
        source.save(&sessions).unwrap();
        crate::agent_names::bind_project_member_session(
            &root,
            &member.agent_member_id,
            "original",
            &source.id,
        )
        .unwrap();
        let revision = crate::agent_registry::SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&member.agent_member_id)
            .unwrap()
            .1;
        let tuning = serde_json::from_value(serde_json::json!({"member_id": member.agent_member_id,
            "model": null, "reasoning": null, "agent_id":"claude", "expected_core_revision":revision})).unwrap();
        assert!(crate::agent_registry::set_member_tuning(&tuning)
            .error
            .is_none());
        let mut config = crate::session_launch::launch_config_from_persisted_session(&source);
        config.suppress_execution_control = true;
        let roots = || {
            panic!("non-Monitor restore without execution control must not scan the host catalog")
        };
        let runtime_handles = std::collections::HashMap::new();
        let names = std::collections::HashSet::new();
        let before = std::fs::read(sessions.join(format!("{}.toml", source.id))).unwrap();
        let input = |saved_restore: bool| OwnerAgentAdmissionInput {
            project_root: &root,
            sessions_dir: &sessions,
            issue_link_cache_dir: temp.path(),
            window_id: "restore",
            materializer_id: "test",
            load_host_project_roots: &roots,
            snapshot: crate::SchedulerWindowSnapshot {
                project_tab_id: "tab".into(),
                observed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                windows: vec![],
            },
            snapshot_tabs: Default::default(),
            runtime_handles: &runtime_handles,
            known_names: &names,
            metadata: OwnerLaunchMetadata {
                inherited_agent_name: saved_restore.then(|| member.name.clone()),
                ..Default::default()
            },
            is_continue_work: false,
            restore_source: saved_restore.then_some(&source),
        };
        for invalid in ["provider", "native", "worktree", "missing", "unsafe"] {
            let mut rejected = config.clone();
            match invalid {
                "provider" => rejected.agent_id = gwt_agent::AgentId::ClaudeCode,
                "native" => rejected.resume_session_id = Some("different-conversation".into()),
                "worktree" => rejected.working_dir = Some(temp.path().into()),
                "missing" => rejected.resume_session_id = None,
                "unsafe" => rejected.predecessor_session_id = Some("../outside".into()),
                _ => unreachable!(),
            }
            assert!(
                prepare_owner_agent_admission(input(false), &mut rejected).is_err(),
                "{invalid} must not authorize an exact member reservation"
            );
        }
        for saved_restore in [true, false] {
            let mut config = config.clone();
            let result = prepare_owner_agent_admission(input(saved_restore), &mut config);
            assert!(
                result.is_ok(),
                "exact owner restore (saved={saved_restore}) must retain old provider: {:?}",
                result.err()
            );
            assert_eq!(config.agent_id, gwt_agent::AgentId::Codex);
            assert_eq!(
                config.env_vars.get("GWT_AGENT_MEMBER_ID"),
                Some(&member.agent_member_id)
            );
            assert_eq!(
                std::fs::read(sessions.join(format!("{}.toml", source.id))).unwrap(),
                before
            );
            crate::agent_names::release_project_member(
                &root,
                &sessions,
                &member.agent_member_id,
                config.env_vars.get("GWT_AGENT_RESERVATION_ID").unwrap(),
            )
            .unwrap();
        }
    }

    /// A finished work whose worktree was cleaned up opens again on its branch,
    /// and under another place when its own one has other work by now.
    #[test]
    fn a_cleaned_up_work_opens_again_from_its_branch() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let own = crate::agent_names::reserve_project_member(
            &root, &sessions, "original", None, None, None, None,
        )
        .unwrap();
        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                name: None,
                agent_id: Some("codex".into()),
            },
            None,
        )
        .unwrap();
        let [first, second] = ["first", "second"].map(|name| {
            let mut session = gwt_agent::Session::new(
                temp.path().join("cleaned-up"),
                "work/finished",
                gwt_agent::AgentId::Codex,
            );
            session.repo_hash = Some(gwt_core::paths::project_scope_hash(&root).to_string());
            session.agent_member_id = Some(own.agent_member_id.clone());
            session.agent_name = Some(own.name.clone());
            session.agent_session_id = Some(format!("{name}-native"));
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.save(&sessions).unwrap();
            let mut config = crate::session_launch::launch_config_from_persisted_session(&session);
            config.suppress_execution_control = true;
            config.working_dir = None;
            config.branch = Some("work/finished".into());
            config
        });
        crate::agent_names::release_project_member(
            &root,
            &sessions,
            &own.agent_member_id,
            "original",
        )
        .unwrap();
        let roots = || panic!("a work without an Issue must not scan the host catalog");
        let runtime_handles = std::collections::HashMap::new();
        let names = std::collections::HashSet::new();
        let open = |mut config: gwt_agent::LaunchConfig| {
            let input = OwnerAgentAdmissionInput {
                project_root: &root,
                sessions_dir: &sessions,
                issue_link_cache_dir: temp.path(),
                window_id: "restore",
                materializer_id: "test",
                load_host_project_roots: &roots,
                snapshot: crate::SchedulerWindowSnapshot {
                    project_tab_id: "tab".into(),
                    observed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                    windows: vec![],
                },
                snapshot_tabs: Default::default(),
                runtime_handles: &runtime_handles,
                known_names: &names,
                metadata: OwnerLaunchMetadata::default(),
                is_continue_work: false,
                restore_source: None,
            };
            prepare_owner_agent_admission(input, &mut config)
                .map(|_| config.env_vars["GWT_AGENT_MEMBER_ID"].clone())
                .map_err(|error| error.to_string())
        };
        let mut elsewhere = first.clone();
        elsewhere.branch = Some("work/other".into());
        assert!(open(elsewhere).is_err(), "it was another branch");
        assert_eq!(open(first).as_ref(), Ok(&own.agent_member_id));
        let other = open(second).expect("the free place takes it");
        assert_ne!(other, own.agent_member_id);
    }

    #[test]
    fn owner_admission_refreshes_same_decision_but_preserves_the_target_fence() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let _clock =
            gwt_core::operation_deadline::ScopedOperationClock::set(std::time::Instant::now());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let repo = dunce::canonicalize(repo).unwrap();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&repo);
        crate::save_scheduler_prefs(
            &prefs_path,
            &crate::SchedulerPrefs {
                enabled: true,
                ..Default::default()
            },
        )
        .unwrap();
        crate::machine_agent_settings::set(
            Some(8),
            crate::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
            "2026-11-01T00:00:00Z",
        )
        .unwrap();
        let input = SchedulerSpawnAdmissionInput {
            project_root: repo.clone(),
            host_project_roots: vec![repo],
            issue_number: 43,
            target_branch: "work/issue-43".into(),
            issue_link_cache_dir: temp.path().join("links"),
        };
        let mut prepared = input.prepare().unwrap();
        assert!(
            prepared.is_current(&input.host_project_roots),
            "baseline must be current"
        );
        let original_decision = prepared.decision.clone();
        let original_purpose = prepared.purpose_title.clone();
        let mut prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
        prefs.priority_order = vec![7];
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(!prepared.is_current(&input.host_project_roots));
        assert!(prepared.can_revalidate(&input.host_project_roots));
        let unchanged_bytes = std::fs::read(&prefs_path).unwrap();

        prepared
            .revalidate_if_needed(&input)
            .expect("owner must retain the same decision after unrelated target prefs churn");
        assert!(prepared.is_current(&input.host_project_roots));
        assert_eq!(prepared.decision, original_decision);
        assert_eq!(prepared.purpose_title, original_purpose);
        assert_eq!(std::fs::read(&prefs_path).unwrap(), unchanged_bytes);

        prefs.open_pr_observations.insert(
            43,
            crate::scheduler::SchedulerOpenPrObservation {
                observed_at: "2026-11-01T00:00:00Z".into(),
                hold: Some(crate::scheduler::SchedulerOpenPrHold {
                    pr_number: 99,
                    lifecycle: "open".into(),
                    auto_merge_enabled: None,
                }),
            },
        );
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(!prepared.can_revalidate(&input.host_project_roots));
        let held_bytes = std::fs::read(&prefs_path).unwrap();
        assert_eq!(
            prepared.revalidate_if_needed(&input),
            Err(SCHEDULER_SPAWN_ADMISSION_STALE.into())
        );
        assert_eq!(std::fs::read(&prefs_path).unwrap(), held_bytes);
    }

    use tracing_subscriber::layer::SubscriberExt;

    type PrefsUpdate = fn(&mut crate::SchedulerPrefs);

    struct PrefsChurn {
        path: PathBuf,
        update: Arc<std::sync::Mutex<Option<PrefsUpdate>>>,
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for PrefsChurn {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _context: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if event.metadata().target() != "gwt.launch.timing" {
                return;
            }
            #[derive(Default)]
            struct CapacityPhase(bool);
            impl tracing::field::Visit for CapacityPhase {
                fn record_debug(
                    &mut self,
                    _field: &tracing::field::Field,
                    _value: &dyn std::fmt::Debug,
                ) {
                }
                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    self.0 |= field.name() == "phase" && value == "monitor_shared_capacity";
                }
            }
            let mut phase = CapacityPhase::default();
            event.record(&mut phase);
            if phase.0 {
                let update = self.update.lock().unwrap().take();
                if let Some(update) = update {
                    crate::try_mutate_scheduler_prefs(&self.path, |prefs| {
                        update(prefs);
                        Ok(())
                    })
                    .unwrap();
                }
            }
        }
    }

    fn admit_after_prefs_update(
        update: PrefsUpdate,
    ) -> Result<PreparedOwnerAgentAdmission, String> {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/repo.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success());
        }
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let cache = crate::issue_cache::issue_cache_root_for_repo_path(&repo).unwrap();
        gwt_github::Cache::new(cache)
            .write_snapshot(&gwt_github::IssueSnapshot {
                number: gwt_github::IssueNumber(7016),
                author_login: None,
                title: "Owner admission".into(),
                body: String::new(),
                labels: vec!["bug".into()],
                state: gwt_github::IssueState::Open,
                updated_at: gwt_github::UpdatedAt(now.clone()),
                comments: Vec::new(),
            })
            .unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&repo);
        crate::save_scheduler_prefs(
            &path,
            &crate::SchedulerPrefs {
                enabled: true,
                launch_profile: Some(
                    serde_json::from_value(serde_json::json!({"agent_id":"codex"})).unwrap(),
                ),
                ..Default::default()
            },
        )
        .unwrap();
        let update = Arc::new(std::sync::Mutex::new(Some(update)));
        let subscriber = tracing_subscriber::registry().with(PrefsChurn {
            path,
            update: update.clone(),
        });
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&repo)
            .branch("work/issue-7016")
            .linked_issue_number(7016)
            .build();
        let result = tracing::subscriber::with_default(subscriber, || {
            prepare_owner_agent_admission(
                OwnerAgentAdmissionInput {
                    project_root: &repo,
                    sessions_dir: &gwt_core::paths::gwt_sessions_dir(),
                    issue_link_cache_dir: &gwt_core::paths::gwt_cache_dir(),
                    window_id: "tab::agent",
                    materializer_id: "gui",
                    load_host_project_roots: &|| Ok(vec![repo.clone()]),
                    snapshot: crate::SchedulerWindowSnapshot {
                        project_tab_id: "tab".into(),
                        observed_at: now,
                        windows: Vec::new(),
                    },
                    snapshot_tabs: std::collections::BTreeSet::from(["tab".into()]),
                    runtime_handles: &std::collections::HashMap::new(),
                    known_names: &HashSet::new(),
                    metadata: OwnerLaunchMetadata {
                        launch_feedback_context: Some(LaunchFeedbackContext {
                            client_id: "fixture".into(),
                            title: "Issues".into(),
                            scheduler_issue_number: Some(7016),
                            scheduler_delivery_id: None,
                            scheduler_project_root: Some(repo.clone()),
                            scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
                            scheduler_autonomous_handoff: None,
                            scheduler_autonomous_submit_started: false,
                            scheduler_review_dispatch: false,
                            pending_review_dispatch: None,
                        }),
                        ..Default::default()
                    },
                    is_continue_work: false,
                    restore_source: None,
                },
                &mut config,
            )
        });
        assert!(update.lock().unwrap().is_none(), "prefs churn was injected");
        result
    }

    #[test]
    fn issue_7016_owner_admission_revalidates_same_decision_prefs_churn() {
        let result = admit_after_prefs_update(|prefs| prefs.priority_order = vec![7]);
        assert!(result.is_ok(), "owner admission failed: {:?}", result.err());
    }

    #[test]
    fn issue_7016_owner_admission_preserves_strict_fences_after_prefs_churn() {
        let result = admit_after_prefs_update(|prefs| {
            prefs.update_drain = Some(crate::SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                reason: crate::SchedulerUpdateDrainReason::Manual,
                automatic: None,
                blocking: Vec::new(),
            });
        });
        assert!(result.is_err_and(|error| error == SCHEDULER_SPAWN_ADMISSION_STALE));
    }
}

#[cfg(test)]
mod not_started_again_tests {
    #[test]
    fn a_restart_that_does_not_come_says_why_without_its_code() {
        for code in [
            "auto_capacity_hold",
            "window_closed",
            "unregistered_pm",
            "interrupted_repeatedly",
            "completed_work_retained",
            "landed_worktree",
            "closed_issue",
            "no_monitor_row",
            "launch_revoked",
            "monitor_stopped",
            "failure_hold",
            "needs_human",
            "execution_blocked",
            "fresh_session_required",
            "session_unreadable",
        ] {
            let words = super::not_started_again(code);
            assert!(words.ends_with('.') && !words.contains('_'), "{words}");
            assert!(!words.contains(code), "{words}");
        }
    }
}
