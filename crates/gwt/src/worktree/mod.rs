//! Host-side worktree maintenance that runs without an operator.

pub mod cleanup;
mod closed_works;
pub mod gc;
pub mod on_request;
pub(crate) mod removal;

/// `~/.gwt/config.toml`, or the defaults when it is missing or unreadable.
pub(crate) fn current_settings() -> gwt_config::Settings {
    let path = gwt_core::paths::gwt_config_path();
    if !path.is_file() {
        return gwt_config::Settings::default();
    }
    gwt_config::Settings::load_from_path(&path).unwrap_or_default()
}

/// The branches `protected_branches` in `~/.gwt/config.toml` names. No clean-up
/// deletes them, whatever their content is.
pub(crate) fn protected_by_settings() -> std::collections::HashSet<String> {
    current_settings().protected_branches.into_iter().collect()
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
