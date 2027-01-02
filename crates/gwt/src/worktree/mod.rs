//! Host-side worktree maintenance that runs without an operator.

pub mod cleanup;
mod closed_works;
pub mod gc;
pub mod on_request;
pub(crate) mod removal;

/// `~/.gwt/config.toml`, or the defaults when it is missing or unreadable.
pub(crate) fn current_settings() -> gwt_config::Settings {
    read_settings().unwrap_or_default()
}

/// `~/.gwt/config.toml`, or the defaults when there is none.
fn read_settings() -> Result<gwt_config::Settings, String> {
    let path = gwt_core::paths::gwt_config_path();
    if matches!(path.try_exists(), Ok(false)) {
        return Ok(gwt_config::Settings::default());
    }
    gwt_config::Settings::load_from_path(&path).map_err(|error| error.to_string())
}

/// The branches `protected_branches` in `~/.gwt/config.toml` names. No clean-up
/// deletes them, whatever their content is (settings-and-profiles FR-045).
/// While the file cannot be read, nobody knows which ones it protects: a
/// clean-up then keeps every branch.
pub(crate) fn protected_by_settings() -> Result<std::collections::HashSet<String>, String> {
    read_settings()
        .map(|settings| settings.protected_branches.into_iter().collect())
        .map_err(|error| format!("the gwt settings could not be read: {error}"))
}

/// The branches on GitHub that no clean-up may take unless somebody names them:
/// what the settings protect and what the user said to keep
/// (pm-self-completion-operations FR-019).
pub(crate) fn kept_on_github(
    repo_path: &std::path::Path,
) -> Result<std::collections::HashSet<String>, String> {
    let mut kept = protected_by_settings()?;
    let retained = gwt_core::retained_branch::load(repo_path).map_err(|error| error.to_string())?;
    kept.extend(retained.into_keys());
    Ok(kept)
}

/// GitHub no longer has `branch`, which a person picked by name: take it off
/// the record of what the user keeps, or say that this failed.
pub(crate) fn no_longer_kept(repo_path: &std::path::Path, branch: &str) -> Result<(), String> {
    gwt_core::retained_branch::forget(repo_path, &[branch.to_string()])
        .map_err(|error| format!("it may still be on record as kept: {error}"))
}

/// Fails with the reason when the settings keep `branch`.
pub(crate) fn settings_let_go_of(branch: &str) -> Result<(), String> {
    if protected_by_settings()?.contains(branch) {
        return Err("protected in the gwt settings".to_string());
    }
    Ok(())
}

/// Called by the Issues scan on every pass, on its worker thread. Reads the
/// settings once; each piece of work runs on a thread of its own.
pub fn maintain(project_root: &std::path::Path, monitor: &crate::SchedulerState) {
    let settings = current_settings();
    gc::maybe_spawn(project_root, &settings.build_artifact_gc);
    cleanup::maybe_spawn(project_root, &settings.worktree_cleanup, monitor);
    closed_works::maybe_spawn(project_root, monitor);
    crate::request_task_sharing::maybe_spawn(project_root, &settings.task_sharing, monitor);
    crate::request_task_sharing::team::observe(project_root, &settings.team, monitor);
}
