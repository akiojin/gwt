//! Project open / clone / tab lifecycle + migration surfacing split out of
//! `app_runtime/mod.rs` for SPEC-3064 Phase 1 (Pass 2).
//!
//! Owns:
//! - Open Project / Reopen Recent / clone-project flows
//!   ([`AppRuntime::open_project_dialog_events`],
//!   [`AppRuntime::clone_project_start_events`],
//!   [`AppRuntime::open_project_path_events`], ...)
//! - GitHub repository search for the clone dialog
//!   (`search_github_repositories`, `parse_github_repository_search_results`)
//! - Explicit Project close ([`AppRuntime::close_project_tab_events`]) and
//!   recent-project bookkeeping
//! - SPEC-1934 migration detection broadcasts / replies
//!   (`recovery_state_label` stays re-exported through `mod.rs` for
//!   `migration.rs`)
//!
//! Behavior-preserving move: `ProjectTabRuntime` / `ProjectOpenTarget` stay
//! in `mod.rs` and are reached via `super`.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::project_route::ProjectOpenControlFailure;
use super::startup::prepare_open_project_window_restores;

/// A closed project is found only in this list, so it holds every project a
/// person is likely to come back to; the bound only keeps the file small.
const RECENT_PROJECTS_KEPT: usize = 200;

#[cfg(test)]
use super::{combined_window_id, PreparedProjectSwitch};
use super::{
    load_restored_workspace_state, normalize_recent_project_path, resolve_project_target,
    same_worktree_path, AppRuntime, BackendEvent, FrontendEvent, OutboundEvent,
    PreparedMigrationSnapshot, PreparedProjectOpen, ProjectContext, ProjectIncarnation,
    ProjectNavigationPayload, ProjectNavigationPrepared, ProjectNavigationRequest,
    ProjectNavigationSource, ProjectOpenTarget, ProjectTabRuntime, UserEvent, Uuid, WindowRegistry,
};

#[derive(Clone, Copy)]
enum PickerPurpose {
    Open,
    CloneParent,
}

impl PickerPurpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::CloneParent => "clone_parent",
        }
    }
}

#[derive(Default)]
pub(crate) struct ProjectPickerState {
    next_id: u64,
    pending: HashMap<String, (u64, PickerPurpose)>,
    // A terminal timeout reply does not mean the native dialog has closed.
    workers: HashMap<String, u64>,
}

fn pick_project_folder_with_deadline(deadline: Instant) -> Result<Option<PathBuf>, String> {
    // The independent runtime timer sends the deadline reply. Keep this worker
    // alive until the native thread exits, including on platforms without a
    // programmatic dialog cancellation API, so another dialog cannot overlap.
    std::thread::Builder::new()
        .name("gwt-project-picker".into())
        .spawn(move || super::native_project_picker::pick_project_folder(deadline))
        .map_err(|error| error.to_string())?
        .join()
        .map_err(|_| "Folder selection worker stopped".to_string())?
}

pub(crate) fn initial_project_tab_incarnations(
    tabs: &[ProjectTabRuntime],
) -> (HashMap<String, ProjectIncarnation>, u64) {
    // Keep cross-boot user grants fenced while leaving ample exact-integer
    // headroom for per-process reopen generations in the browser protocol.
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    let mut next_generation = (u64::from_le_bytes(bytes[..8].try_into().expect("UUID prefix"))
        & ((1_u64 << 52) - 1))
        .max(1);
    let incarnations = tabs
        .iter()
        .map(|tab| {
            let generation = next_generation;
            next_generation = next_generation.saturating_add(1);
            (
                tab.id.clone(),
                ProjectIncarnation {
                    project_key: gwt_core::paths::resolve_project_scope(&tab.project_root).hash,
                    generation,
                    project_root: tab.project_root.clone(),
                    migration_pending: tab.migration_pending,
                },
            )
        })
        .collect();
    (incarnations, next_generation)
}

pub(super) fn recovery_state_label(recovery: gwt_core::migration::RecoveryState) -> &'static str {
    use gwt_core::migration::RecoveryState;
    match recovery {
        RecoveryState::Untouched => "untouched",
        RecoveryState::RolledBack => "rolled_back",
        RecoveryState::Partial => "partial",
    }
}

/// Best-effort `git symbolic-ref --short HEAD` for the migration modal
/// preview. Returns `None` for detached HEAD or unreadable repositories so
/// the frontend can fall back to a neutral label.
fn read_head_branch(project_root: &Path) -> Option<String> {
    let output = gwt_core::process::hidden_command("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(project_root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
    }
}

#[derive(Debug, serde::Deserialize)]
struct GhRepositorySearchRecord {
    // `gh search` and GitHub's own list name the same things differently.
    #[serde(rename = "fullName", alias = "full_name")]
    full_name: Option<String>,
    description: Option<String>,
    #[serde(alias = "html_url")]
    url: Option<String>,
    #[serde(rename = "defaultBranch", alias = "default_branch")]
    default_branch: Option<String>,
    visibility: Option<String>,
    #[serde(rename = "updatedAt", alias = "pushed_at")]
    updated_at: Option<String>,
}

pub(crate) fn parse_github_repository_search_results(
    raw: &str,
) -> Result<Vec<gwt::GitHubRepositorySearchResultView>, String> {
    let records: Vec<GhRepositorySearchRecord> =
        serde_json::from_str(raw).map_err(|error| format!("parse gh search JSON: {error}"))?;
    let mut repositories = Vec::new();
    for record in records {
        let Some(full_name) = record.full_name.filter(|value| !value.trim().is_empty()) else {
            continue;
        };
        let Some(url) = record.url.filter(|value| !value.trim().is_empty()) else {
            continue;
        };
        repositories.push(gwt::GitHubRepositorySearchResultView {
            full_name,
            description: record.description.filter(|value| !value.trim().is_empty()),
            url,
            default_branch: record
                .default_branch
                .filter(|value| !value.trim().is_empty()),
            visibility: record.visibility.filter(|value| !value.trim().is_empty()),
            updated_at: record.updated_at.filter(|value| !value.trim().is_empty()),
            project_key: None,
            open: false,
        });
    }
    Ok(repositories)
}

fn search_github_repositories(
    query: &str,
    limit: usize,
) -> Result<Vec<gwt::GitHubRepositorySearchResultView>, String> {
    let trimmed = query.trim();
    let own = trimmed.is_empty();
    let name = if own {
        "gh api user/repos"
    } else {
        "gh search repos"
    };
    let hub = gwt_core::process_console::global();
    let limit_str = limit.to_string();
    // The GitHub API lists what the person can open, the last changed first.
    let own_args = ["api", "user/repos?sort=pushed&per_page=100"];
    let search_args = [
        "search",
        "repos",
        trimmed,
        "--json",
        "fullName,description,url,defaultBranch,visibility,updatedAt",
        "--limit",
        limit_str.as_str(),
    ];
    let output = gwt_core::process_console::spawn_logged_blocking_with_deadline(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        if own { &own_args[..] } else { &search_args[..] },
        gwt_core::process_console::SpawnOptions::new(name),
        Instant::now() + Duration::from_secs(15),
    )
    .map_err(|error| format!("{name}: {error}"))?;
    if !output.success() {
        let stderr = output.stderr.trim().to_string();
        return Err(if stderr.is_empty() {
            format!("{name} failed")
        } else {
            stderr
        });
    }
    parse_github_repository_search_results(&output.stdout)
}

/// The folders of this computer's projects: of the open ones, and of the closed
/// ones, whose keys may still have to be read.
struct ProjectsHere {
    open: Vec<(PathBuf, gwt_core::repo_hash::ProjectKey)>,
    recent: Vec<(PathBuf, Option<gwt_core::repo_hash::ProjectKey>)>,
}

impl ProjectsHere {
    /// Each project's folder, its key, and whether it is open. Reads Git for a
    /// key that is not known yet, so never on the main thread.
    fn all(self) -> impl Iterator<Item = (PathBuf, gwt_core::repo_hash::ProjectKey, bool)> {
        let recent = self.recent.into_iter().map(|(path, key)| {
            let key = key.unwrap_or_else(|| gwt_core::paths::resolve_project_scope(&path).hash);
            (path, key, false)
        });
        self.open
            .into_iter()
            .map(|(path, key)| (path, key, true))
            .chain(recent)
    }
}

/// Marks the repositories that are projects here. A project can be kept under a
/// key from before it had an address, so its origin counts too.
fn with_projects_here(
    mut repositories: Vec<gwt::GitHubRepositorySearchResultView>,
    projects: ProjectsHere,
) -> Vec<gwt::GitHubRepositorySearchResultView> {
    let here = projects
        .all()
        .map(|(path, key, open)| (gwt_core::repo_hash::origin_hash(&path), key, open))
        .collect::<Vec<_>>();
    for repository in &mut repositories {
        let wanted = gwt_core::repo_hash::compute_repo_hash(&repository.url);
        if let Some((_, key, open)) = here
            .iter()
            .find(|(origin, key, _)| *key == wanted || origin.as_ref() == Some(&wanted))
        {
            repository.project_key = Some(key.to_string());
            repository.open = *open;
        }
    }
    repositories
}

fn detect_dirty(project_root: &Path) -> bool {
    gwt_core::process::hidden_command("git")
        .args(["status", "--porcelain"])
        .current_dir(project_root)
        .output()
        .map(|out| out.status.success() && !out.stdout.is_empty())
        .unwrap_or(false)
}

/// The folders of the locked worktrees of `project_root`. Mirrors the more
/// thorough check inside `gwt_core::migration::validator::check_locked_worktrees`.
fn detect_locked_worktrees(project_root: &Path) -> Vec<String> {
    let Ok(output) = gwt_core::process::hidden_command("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(project_root)
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    gwt::project_inspection::locked_worktrees(&String::from_utf8_lossy(&output.stdout))
}

fn prepare_migration_snapshot(target: &ProjectOpenTarget) -> Option<PreparedMigrationSnapshot> {
    target.needs_migration.then(|| PreparedMigrationSnapshot {
        branch: read_head_branch(&target.project_root),
        has_dirty: detect_dirty(&target.project_root),
        locked_worktrees: detect_locked_worktrees(&target.project_root),
        has_submodules: target.project_root.join(".gitmodules").is_file(),
        leftover: Box::new(gwt_core::migration::journal::leftover(&target.project_root)),
    })
}

/// Before anything is saved for it: only a project gwt has no record of waits
/// for its first order.
fn hold_new_project(project_root: &Path) {
    let known = gwt::workspace_state_path(project_root).exists()
        || gwt::scheduler_prefs_path_for_repo_path(project_root).exists();
    if let Err(error) = gwt::hold_until_first_order(project_root, known) {
        tracing::warn!(%error, "the project's first order could not be recorded");
    }
}

fn prepare_project_open(
    path: PathBuf,
    sessions_dir: PathBuf,
) -> Result<ProjectNavigationPayload, String> {
    let target = resolve_project_target(&path)?;
    let project_key = gwt_core::paths::resolve_project_scope(&target.project_root).hash;
    if !gwt::overall_pm::is_home(&target.project_root) {
        hold_new_project(&target.project_root);
    }
    let workspace =
        load_restored_workspace_state(&target.project_root).map_err(|error| error.to_string())?;
    let window_restores = prepare_open_project_window_restores(
        &workspace,
        &sessions_dir,
        target.kind,
        target.needs_migration,
    );
    let recent_path = normalize_recent_project_path(&target.project_root);
    let migration = prepare_migration_snapshot(&target);
    Ok(ProjectNavigationPayload::Open(PreparedProjectOpen {
        target,
        project_key,
        workspace,
        window_restores,
        recent_path,
        migration,
    }))
}

#[cfg(test)]
fn prepare_project_switch(
    tab_id: String,
    project_root: PathBuf,
) -> Result<ProjectNavigationPayload, String> {
    Ok(ProjectNavigationPayload::Switch(PreparedProjectSwitch {
        tab_id,
        project_key: gwt_core::paths::resolve_project_scope(&project_root).hash,
    }))
}

/// What the person chose before the project opens. Saved first, so nothing
/// starts on an account or a branch it does not use.
#[derive(Debug, Default)]
pub(crate) struct OpeningChoices {
    pub(crate) accounts: Option<Vec<String>>,
    pub(crate) base_branch: Option<String>,
    /// It opens stopped, and only a person starts it.
    pub(crate) stopped: bool,
    /// Whether the files of the project may run code, when the person was
    /// asked (first-run-setup FR-052).
    pub(crate) trusts_files: Option<bool>,
}

impl OpeningChoices {
    /// Keep whether the person trusts the project. A no goes first, so that no
    /// earlier yes is left when the rest fails, and a yes goes last.
    fn save_trust(&self, project_root: &Path, trusted: bool, noes: u64) -> Result<(), String> {
        if self.trusts_files != Some(trusted) {
            return Ok(());
        }
        let project_root = resolve_project_target(project_root)?.project_root;
        gwt::project_trust::answer(&project_root, trusted, noes)
            .map_err(|error| format!("Could not save whether you trust this project: {error}"))
    }

    /// `noes` is [`gwt::project_trust::noes_so_far`] from when Start was pressed.
    fn save(&self, project_root: &Path, noes: u64) -> Result<(), String> {
        self.save_trust(project_root, false, noes)?;
        if self.accounts.is_some() || self.stopped {
            // Saving one makes a record of the project, and only a project
            // without one waits for its first order.
            hold_new_project(project_root);
        }
        if self.stopped {
            gwt::pm_registry::set_pm_paused(project_root, true)
                .and_then(|_| gwt::stop_project_for_person(project_root))
                .map_err(|error| {
                    format!("Could not save that the project stays stopped: {error}")
                })?;
        }
        if let Some(branch) = &self.base_branch {
            gwt_git::choose_base_branch(project_root, Some(branch))
                .map_err(|error| error.to_string())?;
        }
        if let Some(chosen) = self.accounts.clone() {
            super::execution_environments::save_opening_accounts(project_root, chosen)?;
        }
        self.save_trust(project_root, true, noes)
    }
}

impl AppRuntime {
    /// Publish snapshots only to viewers of the explicitly selected project.
    pub(crate) fn project_snapshot_broadcasts(
        &mut self,
        context: &ProjectContext,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        if let Some(event) = self.active_work_projection_broadcast_on_tab_change(&context.tab_id) {
            events.push(event);
        }
        events.extend(self.pm_status_broadcast_events(context));
        events
    }

    pub(crate) fn open_project_dialog_events(&mut self, client_id: &str) -> Vec<OutboundEvent> {
        self.request_project_picker(client_id, PickerPurpose::Open)
    }

    fn request_project_picker(
        &mut self,
        client_id: &str,
        purpose: PickerPurpose,
    ) -> Vec<OutboundEvent> {
        if self.project_picker.workers.contains_key(client_id) {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PickerBusy {
                    purpose: purpose.as_str().into(),
                    message: "Folder selection is already open. Finish or cancel it first.".into(),
                },
            )];
        }
        self.project_picker.next_id = self
            .project_picker
            .next_id
            .checked_add(1)
            .expect("picker request id exhausted");
        let request_id = self.project_picker.next_id;
        self.project_picker
            .pending
            .insert(client_id.into(), (request_id, purpose));
        self.project_picker
            .workers
            .insert(client_id.into(), request_id);
        let deadline = Instant::now() + Duration::from_secs(120);
        // The deadline must run independently of the blocking pool: a queued
        // dialog still owes its client a terminal reply within the same budget.
        match &self.blocking_tasks {
            super::BlockingTaskSpawner::Tokio(handle, _) => {
                let proxy = self.proxy.clone();
                let client_id = client_id.to_string();
                drop(handle.spawn(async move {
                    tokio::time::sleep_until(deadline.into()).await;
                    proxy.send(UserEvent::ProjectPickerFinished {
                        client_id,
                        request_id,
                        worker_finished: false,
                        result: Err("Folder selection timed out".into()),
                    });
                }));
            }
            #[cfg(test)]
            _ => {}
        }
        let proxy = self.proxy.clone();
        let client = client_id.to_string();
        let mut events = vec![OutboundEvent::reply(
            client_id,
            BackendEvent::PickerStarted {
                request_id,
                purpose: purpose.as_str().into(),
            },
        )];
        tracing::info!(
            request_id,
            client_id,
            purpose = purpose.as_str(),
            "project picker started"
        );
        if let Err(error) = self.blocking_tasks.try_spawn_reading(move || {
            let result = pick_project_folder_with_deadline(deadline);
            proxy.send(UserEvent::ProjectPickerFinished {
                client_id: client,
                request_id,
                worker_finished: true,
                result,
            });
        }) {
            events.extend(self.handle_project_picker_finished(
                client_id,
                request_id,
                true,
                Err(error),
            ));
        }
        events
    }

    pub(crate) fn handle_project_picker_finished(
        &mut self,
        client_id: &str,
        request_id: u64,
        worker_finished: bool,
        result: Result<Option<PathBuf>, String>,
    ) -> Vec<OutboundEvent> {
        if worker_finished && self.project_picker.workers.get(client_id) == Some(&request_id) {
            self.project_picker.workers.remove(client_id);
        }
        let Some(&(pending_id, purpose)) = self.project_picker.pending.get(client_id) else {
            return Vec::new();
        };
        if pending_id != request_id {
            return Vec::new();
        }
        self.project_picker.pending.remove(client_id);
        let purpose_name = purpose.as_str().to_string();
        let mut events = Vec::new();
        let event = match result {
            Ok(Some(path)) => {
                tracing::info!(request_id, client_id, purpose = %purpose_name, path = %path.display(), "project picker picked");
                let selected = BackendEvent::PickerSelected {
                    request_id,
                    purpose: purpose_name,
                    path: gwt::home_path::shown(&path),
                };
                if matches!(purpose, PickerPurpose::Open) {
                    events.extend(self.open_project_path_with_request_events(
                        path,
                        Some(format!("picker:{request_id}")),
                        OpeningChoices::default(),
                    ));
                }
                selected
            }
            Ok(None) => {
                tracing::info!(request_id, client_id, purpose = %purpose_name, "project picker cancelled");
                BackendEvent::PickerCancelled {
                    request_id,
                    purpose: purpose_name,
                }
            }
            Err(message) => {
                tracing::warn!(request_id, client_id, purpose = %purpose_name, %message, "project picker failed");
                BackendEvent::PickerError {
                    request_id,
                    purpose: purpose_name,
                    message,
                }
            }
        };
        events.insert(0, OutboundEvent::reply(client_id, event));
        events
    }

    #[cfg(test)]
    pub(crate) fn open_project_dialog_selection_events(
        &mut self,
        selected: Option<PathBuf>,
    ) -> Vec<OutboundEvent> {
        let Some(path) = selected else {
            return Vec::new();
        };
        self.request_project_open(
            path,
            ProjectNavigationSource::Open { request_id: None },
            OpeningChoices::default(),
        )
    }

    pub(crate) fn select_clone_project_parent_events(
        &mut self,
        client_id: &str,
    ) -> Vec<OutboundEvent> {
        self.request_project_picker(client_id, PickerPurpose::CloneParent)
    }

    pub(crate) fn github_repository_search_events(
        &mut self,
        client_id: &str,
        query: &str,
    ) -> Vec<OutboundEvent> {
        let proxy = self.proxy.clone();
        let client = client_id.to_string();
        let search_query = query.to_string();
        let projects = self.projects_here();
        if let Err(message) = self.blocking_tasks.try_spawn_reading(move || {
            let event = match search_github_repositories(&search_query, 20) {
                Ok(repositories) => BackendEvent::GithubRepositorySearchResults {
                    query: search_query,
                    repositories: with_projects_here(repositories, projects),
                },
                Err(message) => BackendEvent::GithubRepositorySearchError {
                    query: search_query,
                    message,
                },
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                client, event,
            )]));
        }) {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::GithubRepositorySearchError {
                    query: query.into(),
                    message,
                },
            )];
        }
        Vec::new()
    }

    /// The folders under Git where this computer keeps projects.
    pub(crate) fn project_folders_events(&self, client_id: String) -> Vec<OutboundEvent> {
        let projects = self.projects_here();
        let last_used = self.last_used_project();
        let proxy = self.proxy.clone();
        self.blocking_tasks.spawn_reading(move || {
            let place = gwt::machine_settings::projects_folder(
                &gwt_core::paths::gwt_config_path(),
                last_used.as_deref(),
                gwt_config::home::user_home().as_deref(),
            );
            let known = projects
                .all()
                .map(|(path, key, open)| (path, key.to_string(), open))
                .collect::<Vec<_>>();
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                client_id,
                BackendEvent::ProjectFolders {
                    folders: gwt::project_finder::project_folders(place, &known),
                },
            )]));
        });
        Vec::new()
    }

    fn projects_here(&self) -> ProjectsHere {
        ProjectsHere {
            open: self
                .project_tab_incarnations
                .values()
                // The overall PM's place is no project, and nothing beside it is.
                .filter(|incarnation| !gwt::overall_pm::is_home(&incarnation.project_root))
                .map(|incarnation| {
                    (
                        incarnation.project_root.clone(),
                        incarnation.project_key.clone(),
                    )
                })
                .collect(),
            recent: self
                .recent_projects
                .iter()
                .map(|entry| {
                    (
                        entry.path.clone(),
                        self.recent_project_key(&entry.path).cloned(),
                    )
                })
                .collect(),
        }
    }

    pub(crate) fn clone_project_start_events(
        &mut self,
        client_id: &str,
        url: &str,
        parent_path: &str,
        choices: OpeningChoices,
    ) -> Vec<OutboundEvent> {
        let trimmed_url = url.trim();
        if trimmed_url.is_empty() {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::CloneProjectError {
                    message: "repository URL is required".to_string(),
                    existing_project_key: None,
                },
            )];
        }
        let trimmed_parent = parent_path.trim();
        if trimmed_parent.is_empty() {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::CloneProjectError {
                    message: "destination parent folder is required".to_string(),
                    existing_project_key: None,
                },
            )];
        }

        let proxy = self.proxy.clone();
        let client_id = client_id.to_string();
        let url = trimmed_url.to_string();
        let parent = gwt::home_path::read(trimmed_parent);
        let project_key = gwt_core::repo_hash::compute_repo_hash(trimmed_url);
        let projects = self.projects_here();
        let noes = gwt::project_trust::noes_so_far();
        let worker_client_id = client_id.clone();
        self.blocking_tasks.spawn(move || {
            // Recent identities may not be hydrated yet. Resolve them here,
            // before clone creates directories or starts Git, off the tao thread.
            let existing_project_key = projects
                .all()
                .find(|(path, key, _)| {
                    *key == project_key
                        || gwt_core::repo_hash::origin_hash(path).as_ref() == Some(&project_key)
                })
                .map(|(_, key, _)| key);
            if let Some(existing_project_key) = existing_project_key {
                proxy.send(UserEvent::CloneProjectError {
                    client_id: worker_client_id,
                    message: "Repository is already registered.".to_string(),
                    existing_project_key: Some(existing_project_key.to_string()),
                });
                return;
            }
            proxy.send(UserEvent::CloneProjectProgress {
                client_id: worker_client_id.clone(),
                message: "Cloning repository...".to_string(),
            });
            // A copy that is there from a start that failed keeps no yes.
            let take_back = || {
                let Ok(there) = gwt_git::derive_github_project_clone_target(&url, &parent) else {
                    return;
                };
                let same = gwt_core::repo_hash::origin_hash(&there.workspace_home)
                    == Some(gwt_core::repo_hash::compute_repo_hash(&url));
                if same {
                    if let Err(error) = choices.save_trust(&there.workspace_home, false, noes) {
                        tracing::warn!(%error, "an earlier answer could not be taken back");
                    }
                }
            };
            take_back();
            let cloned = gwt_git::clone_project_as_nested_bare(&url, &parent)
                .map_err(|error| error.to_string())
                .and_then(|outcome| {
                    // Before the project opens, so nothing starts on one it
                    // does not use.
                    choices.save(&outcome.workspace_home, noes)?;
                    proxy.send(UserEvent::CloneProjectProgress {
                        client_id: worker_client_id.clone(),
                        message: "Opening the project...".to_string(),
                    });
                    Ok(outcome)
                });
            if cloned.is_err() {
                // Another copy may have been made at the same time.
                take_back();
            }
            match cloned {
                Ok(outcome) => proxy.send(UserEvent::CloneProjectDone {
                    client_id: worker_client_id,
                    workspace_home: outcome.workspace_home,
                }),
                Err(message) => proxy.send(UserEvent::CloneProjectError {
                    client_id: worker_client_id,
                    message,
                    existing_project_key: None,
                }),
            }
        });

        vec![OutboundEvent::reply(
            client_id,
            BackendEvent::CloneProjectProgress {
                message: "Cloning repository...".to_string(),
            },
        )]
    }

    pub(crate) fn open_project_path_events(&mut self, path: PathBuf) -> Vec<OutboundEvent> {
        self.request_project_open(
            path,
            ProjectNavigationSource::Open { request_id: None },
            OpeningChoices::default(),
        )
    }

    /// Open the closed project that a page (`/p/<key>`) waits for.
    pub(super) fn open_project_route_events(
        &mut self,
        project_key: gwt_core::repo_hash::ProjectKey,
        path: PathBuf,
    ) -> Vec<OutboundEvent> {
        let source = ProjectNavigationSource::Route {
            project_key,
            path: path.clone(),
        };
        self.request_project_open(path, source, OpeningChoices::default())
    }

    pub(crate) fn open_project_path_with_request_events(
        &mut self,
        path: PathBuf,
        request_id: Option<String>,
        choices: OpeningChoices,
    ) -> Vec<OutboundEvent> {
        self.request_project_open(path, ProjectNavigationSource::Open { request_id }, choices)
    }

    pub(crate) fn handle_clone_project_done(
        &mut self,
        client_id: &str,
        workspace_home: &Path,
    ) -> Vec<OutboundEvent> {
        self.request_project_open(
            workspace_home.to_path_buf(),
            ProjectNavigationSource::Clone {
                client_id: client_id.to_string(),
                workspace_home: workspace_home.to_path_buf(),
            },
            OpeningChoices::default(),
        )
    }

    fn next_project_navigation_request_id(&mut self) -> u64 {
        self.project_navigation_request =
            self.project_navigation_request.checked_add(1).unwrap_or(1);
        self.project_navigation_request
    }

    fn reserve_project_navigation(
        &mut self,
        source: ProjectNavigationSource,
        target_incarnation: Option<ProjectIncarnation>,
    ) -> ProjectNavigationRequest {
        let request = ProjectNavigationRequest {
            id: self.next_project_navigation_request_id(),
            source,
            target_incarnation,
        };
        self.pending_project_navigation = Some(request.clone());
        request
    }

    /// Create the overall PM's place when it is not there yet, and open it.
    pub(super) fn request_overall_pm_home(&mut self) -> Vec<OutboundEvent> {
        self.request_project_open(
            PathBuf::new(),
            ProjectNavigationSource::OverallPm,
            OpeningChoices::default(),
        )
    }

    fn request_project_open(
        &mut self,
        path: PathBuf,
        source: ProjectNavigationSource,
        choices: OpeningChoices,
    ) -> Vec<OutboundEvent> {
        let request = self.reserve_project_navigation(source, None);
        tracing::info!(request_id = request.id, path = %path.display(), "project-open preparation started");
        // Issue #4145 AC-1: start of the project-open route; closed in
        // `handle_project_navigation_prepared` once the tab is committed.
        self.project_open_started = Some((request.id, Instant::now()));
        let request_for_worker = request.clone();
        let proxy = self.proxy.clone();
        let sessions_dir = self.sessions_dir.clone();
        let noes = gwt::project_trust::noes_so_far();
        let prepares_overall_pm = request.source == ProjectNavigationSource::OverallPm;
        let explained =
            matches!(request.source, ProjectNavigationSource::Route { .. }).then(|| path.clone());
        // Its page asked for the project that was in this folder.
        let expects_repository = explained.is_some()
            && self
                .recent_projects
                .iter()
                .any(|entry| entry.path == path && entry.kind == gwt::ProjectKind::Git);
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let result = if prepares_overall_pm {
                gwt::overall_pm::prepare_home()
                    .map_err(|error| error.to_string())
                    .and_then(|home| prepare_project_open(home, sessions_dir))
            } else if expects_repository && crate::runtime_support::repository_left(&path) {
                Err("the project's Git repository is not in its folder".to_string())
            } else {
                choices
                    .save(&path, noes)
                    .and_then(|()| prepare_project_open(path, sessions_dir))
            };
            let folder = explained.filter(|_| result.is_err()).map(|path| {
                if expects_repository && crate::runtime_support::repository_left(&path) {
                    gwt::ProjectFolderState::NoRepository
                } else {
                    crate::runtime_support::project_folder_state(&path)
                }
            });
            proxy.send(UserEvent::ProjectNavigationPrepared(Box::new(
                ProjectNavigationPrepared {
                    request: request_for_worker,
                    result,
                    folder,
                },
            )));
        }) {
            tracing::warn!(request_id = request.id, %error, "project-open preparation could not start");
            if self
                .pending_project_navigation
                .as_ref()
                .is_some_and(|pending| pending.id == request.id)
            {
                self.pending_project_navigation = None;
            }
            return self.project_open_error_events(&request.source, error);
        }
        Vec::new()
    }

    fn project_open_error_events(
        &self,
        source: &ProjectNavigationSource,
        message: String,
    ) -> Vec<OutboundEvent> {
        let event = match source {
            // Nobody asked for it, and the next look tries again.
            ProjectNavigationSource::OverallPm => {
                tracing::warn!(%message, "the overall PM's place could not be opened");
                return Vec::new();
            }
            ProjectNavigationSource::Clone { .. } => BackendEvent::CloneProjectError {
                message,
                existing_project_key: None,
            },
            ProjectNavigationSource::Route { project_key, path } => {
                return self.unopened_folder_events(project_key, path, None, message);
            }
            ProjectNavigationSource::Open { request_id } => BackendEvent::ProjectOpenError {
                message,
                request_id: request_id.clone(),
            },
            #[cfg(test)]
            ProjectNavigationSource::Switch { .. } => BackendEvent::ProjectOpenError {
                message,
                request_id: None,
            },
        };
        vec![match source {
            ProjectNavigationSource::Clone { client_id, .. } => {
                OutboundEvent::reply(client_id, event)
            }
            _ => OutboundEvent::hub(event),
        }]
    }

    fn project_navigation_request_is_current(&self, request: &ProjectNavigationRequest) -> bool {
        if self.pending_project_navigation.as_ref() != Some(request) {
            return false;
        }
        request.target_incarnation.as_ref().is_none_or(|expected| {
            #[cfg(test)]
            if let ProjectNavigationSource::Switch { tab_id } = &request.source {
                return self.project_tab_incarnations.get(tab_id) == Some(expected);
            }
            let _ = expected;
            false
        })
    }

    /// Issue #4145 AC-1: close the project-open route when the committed
    /// navigation matches the request that opened it. A superseded request
    /// leaves the slot alone so the newer open still gets its own sample.
    fn record_project_open_route(&mut self, request_id: u64) {
        let Some((pending_id, started)) = self.project_open_started else {
            return;
        };
        if pending_id != request_id {
            return;
        }
        self.project_open_started = None;
        gwt::perf::record_route(gwt::perf::PerfRoute::ProjectOpen, started.elapsed());
    }

    pub(crate) fn handle_project_navigation_prepared(
        &mut self,
        prepared: ProjectNavigationPrepared,
    ) -> Vec<OutboundEvent> {
        if !self.project_navigation_request_is_current(&prepared.request) {
            tracing::warn!(
                request_id = prepared.request.id,
                "project-open preparation superseded"
            );
            self.settle_project_open_waiter(
                prepared.request.id,
                Err(ProjectOpenControlFailure::Unavailable(
                    "superseded by a newer project navigation".to_string(),
                )),
            );
            if matches!(
                &prepared.request.source,
                ProjectNavigationSource::Clone { .. }
            ) {
                return self.project_open_error_events(
                    &prepared.request.source,
                    "superseded by a newer project navigation".to_string(),
                );
            }
            if let ProjectNavigationSource::Route { project_key, path } = &prepared.request.source {
                return self.superseded_project_route_events(project_key, path);
            }
            return Vec::new();
        }
        match prepared.result {
            Err(error) => {
                tracing::warn!(request_id = prepared.request.id, %error, "project-open preparation failed");
                self.pending_project_navigation = None;
                self.settle_project_open_waiter(
                    prepared.request.id,
                    Err(ProjectOpenControlFailure::Rejected(error.clone())),
                );
                match &prepared.request.source {
                    ProjectNavigationSource::Route { project_key, path } => {
                        self.unopened_folder_events(project_key, path, prepared.folder, error)
                    }
                    source => self.project_open_error_events(source, error),
                }
            }
            Ok(ProjectNavigationPayload::Open(open)) => {
                tracing::info!(request_id = prepared.request.id, project_key = %open.project_key, "project-open preparation finished");
                #[cfg(test)]
                if matches!(
                    prepared.request.source,
                    ProjectNavigationSource::Switch { .. }
                ) {
                    return Vec::new();
                }
                self.pending_project_navigation = None;
                let project_key = open.project_key.clone();
                match self.commit_prepared_project_open(open, &prepared.request.source) {
                    Ok(mut events) => {
                        if let ProjectNavigationSource::Route {
                            project_key: asked, ..
                        } = &prepared.request.source
                        {
                            events.extend(super::project_route::moved_address_event(
                                asked,
                                &project_key,
                            ));
                        }
                        self.record_project_open_route(prepared.request.id);
                        self.settle_project_open_waiter(prepared.request.id, Ok(project_key));
                        events
                    }
                    Err(error) => {
                        tracing::warn!(request_id = prepared.request.id, %error, "project open failed");
                        self.settle_project_open_waiter(
                            prepared.request.id,
                            Err(ProjectOpenControlFailure::Rejected(error.clone())),
                        );
                        self.project_open_error_events(&prepared.request.source, error)
                    }
                }
            }
            #[cfg(test)]
            Ok(ProjectNavigationPayload::Switch(switch)) => {
                let ProjectNavigationSource::Switch { tab_id } = &prepared.request.source else {
                    return Vec::new();
                };
                if tab_id != &switch.tab_id
                    || prepared
                        .request
                        .target_incarnation
                        .as_ref()
                        .is_none_or(|incarnation| incarnation.project_key != switch.project_key)
                {
                    return Vec::new();
                }
                self.pending_project_navigation = None;
                if let Some(tab) = self.tab(&switch.tab_id) {
                    self.spawn_work_events_ingest_for_project_key(
                        tab.project_root.clone(),
                        switch.project_key,
                        false,
                        None,
                    );
                }
                Vec::new()
            }
        }
    }

    fn commit_prepared_project_open(
        &mut self,
        prepared: PreparedProjectOpen,
        source: &ProjectNavigationSource,
    ) -> Result<Vec<OutboundEvent>, String> {
        gwt::profile_dispatch::register_environment_project(
            &gwt_core::paths::gwt_config_path(),
            &prepared.target.project_root,
        )
        .map_err(|error| error.to_string())?;
        let overall_pm = *source == ProjectNavigationSource::OverallPm;
        if !overall_pm {
            self.remember_prepared_recent_project(&prepared);
        }
        // The person opened it, maybe after putting right what kept it from
        // running.
        self.daemon_supervisor
            .resume_starts(&prepared.target.project_root);
        let existing_tab_id =
            self.project_tab_incarnations
                .iter()
                .find_map(|(tab_id, incarnation)| {
                    (incarnation.project_key == prepared.project_key).then(|| tab_id.clone())
                });
        let (tab_id, new_tab) = if let Some(tab_id) = existing_tab_id {
            (tab_id, false)
        } else {
            let tab_id = format!("project-{}", Uuid::new_v4().simple());
            self.tabs.push(ProjectTabRuntime {
                id: tab_id.clone(),
                title: prepared.target.title.clone(),
                project_root: prepared.target.project_root.clone(),
                kind: prepared.target.kind,
                workspace: WindowRegistry::from_persisted(prepared.workspace),
                migration_pending: prepared.target.needs_migration,
                main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
            });
            let generation = self.next_project_incarnation;
            self.next_project_incarnation = self.next_project_incarnation.saturating_add(1);
            self.project_tab_incarnations.insert(
                tab_id.clone(),
                ProjectIncarnation {
                    project_key: prepared.project_key.clone(),
                    generation,
                    project_root: prepared.target.project_root.clone(),
                    migration_pending: prepared.target.needs_migration,
                },
            );
            (tab_id, true)
        };

        self.refresh_project_state(&tab_id);
        if new_tab {
            // Persisted windows need addresses before restore or frontend requests.
            // Register only this Project: rebuilding the global lookup would
            // invalidate unrelated Projects' window lifecycle generations.
            let window_ids = self
                .tab(&tab_id)
                .expect("opened project tab")
                .workspace
                .persisted()
                .windows
                .iter()
                .map(|window| window.id.clone())
                .collect::<Vec<_>>();
            for window_id in window_ids {
                self.register_window(&tab_id, &window_id);
            }
        }
        let context = self
            .project_context(&tab_id)
            .expect("opened project context");
        // A backend context publishes its incarnation without granting a view.
        // This also replaces an earlier GUI's persisted open observation.
        if let Err(error) = self.persist_actual_project_views(&context) {
            tracing::warn!(%error, "Project context observation could not be published");
        }
        #[cfg(test)]
        self.set_active_tab(tab_id.clone());
        self.register_project_log_scope(&tab_id);
        let project_scope = self.project_log_scope_for_tab(&tab_id).cloned();
        let _project_scope = project_scope.as_ref().map(|scope| scope.enter());
        if let ProjectNavigationSource::Clone { workspace_home, .. } = source {
            self.remember_recent_clone_workspace_home(workspace_home);
        }
        let _ = self.persist();

        let opened = BackendEvent::ProjectOpened {
            project_key: prepared.project_key.to_string(),
            title: prepared.target.title.clone(),
            request_id: match source {
                ProjectNavigationSource::Open { request_id } => request_id.clone(),
                _ => None,
            },
        };
        let opened = match source {
            ProjectNavigationSource::Clone { client_id, .. } => {
                OutboundEvent::reply(client_id, opened)
            }
            _ => OutboundEvent::hub(opened),
        };
        let mut events = vec![
            self.hub_state_broadcast(),
            self.workspace_state_broadcast(&context),
        ];
        if !overall_pm {
            events.push(opened);
        }
        if new_tab {
            if self.project_execution_admission(&context, &[]).is_ok() {
                events.extend(
                    self.restore_prepared_open_project_windows(&tab_id, prepared.window_restores),
                );
                events.extend(self.ensure_pm_agent_for_tab(
                    &tab_id,
                    crate::app_runtime::pm::PmEnsureTrigger::Automatic,
                ));
            } else if let Some(state) = self.project_state_mut(&context) {
                state.project_views.deferred_restores = prepared.window_restores;
            }
            self.spawn_work_events_ingest_for_project_key(
                prepared.target.project_root.clone(),
                prepared.project_key,
                true,
                None,
            );
        }
        // Window restore and PM ensure may report intermediate PM state.
        // Replace those snapshots at this aggregation boundary with one final
        // active-project bundle after every restore and ensure mutation has
        // settled.
        events.retain(|outbound| !matches!(outbound.event, BackendEvent::PmStatus { .. }));
        events.extend(self.project_snapshot_broadcasts(&context));
        if let Some(snapshot) = prepared.migration.as_ref() {
            events.push(OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::MigrationDetected {
                    tab_id: tab_id.clone(),
                    project_root: prepared.target.project_root.display().to_string(),
                    branch: snapshot.branch.clone(),
                    has_dirty: snapshot.has_dirty,
                    locked_worktrees: snapshot.locked_worktrees.clone(),
                    has_submodules: snapshot.has_submodules,
                },
            ));
            if let Some(event) = self.migration_state_event(
                &tab_id,
                &prepared.target.project_root,
                &snapshot.leftover,
            ) {
                events.push(OutboundEvent::project(context.project_key.clone(), event));
            }
        }
        if let ProjectNavigationSource::Clone {
            client_id,
            workspace_home,
        } = source
        {
            events.push(OutboundEvent::reply(
                client_id,
                BackendEvent::CloneProjectDone {
                    project_key: context.project_key.to_string(),
                    workspace_home: workspace_home.display().to_string(),
                },
            ));
        }
        Ok(events)
    }

    /// Issue #2867: Recent Projects は同一プロジェクトの worktree で埋め尽く
    /// されないよう、`target.project_root` を workspace home に正規化してから
    /// 登録する。タブ open 時の direct-pick semantics は `target.title` 側で
    /// 保持する（例: git subdir を選んだ場合の選択ディレクトリ名）。
    fn remember_prepared_recent_project(&mut self, prepared: &PreparedProjectOpen) {
        let title = if prepared.recent_path == prepared.target.project_root {
            prepared.target.title.clone()
        } else {
            gwt::project_title_from_path(&prepared.recent_path)
        };
        self.remember_project_place(
            &prepared.recent_path,
            title,
            prepared.target.kind,
            &prepared.project_key,
        );
    }

    pub(super) fn remember_project_place(
        &mut self,
        path: &Path,
        title: String,
        kind: gwt::ProjectKind,
        project_key: &gwt_core::repo_hash::ProjectKey,
    ) {
        self.recent_projects
            .retain(|entry| !same_worktree_path(&entry.path, path));
        self.recent_projects.insert(
            0,
            gwt::RecentProjectEntry {
                path: path.to_path_buf(),
                title,
                kind,
                project_key: Some(project_key.to_string()),
                opened_at: Some(gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()),
                off_list: false,
            },
        );
        self.recent_projects.truncate(RECENT_PROJECTS_KEPT);
        self.remember_recent_project_key(path.to_path_buf(), project_key.clone());
    }

    pub(crate) fn refresh_project_tab_incarnation(&mut self, tab_id: &str) {
        let window_ids = self
            .window_lookup
            .iter()
            .filter(|(_, address)| address.tab_id == tab_id)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for window_id in window_ids {
            self.invalidate_launch_delivery_ack(&window_id);
            self.initial_launch_workers.remove(&window_id);
            self.pending_launch_completions.remove(&window_id);
        }
        let Some(tab) = self.tab(tab_id).cloned() else {
            self.project_tab_incarnations.remove(tab_id);
            self.refresh_project_state(tab_id);
            return;
        };
        let generation = self.next_project_incarnation;
        self.next_project_incarnation = self.next_project_incarnation.saturating_add(1);
        self.project_tab_incarnations.insert(
            tab_id.to_string(),
            ProjectIncarnation {
                project_key: gwt_core::paths::resolve_project_scope(&tab.project_root).hash,
                generation,
                project_root: tab.project_root,
                migration_pending: tab.migration_pending,
            },
        );
        self.refresh_project_state(tab_id);
    }

    fn remember_recent_clone_workspace_home(&mut self, workspace_home: &Path) {
        let canonical_home =
            dunce::canonicalize(workspace_home).unwrap_or_else(|_| workspace_home.to_path_buf());
        let project_key = self
            .recent_projects
            .iter()
            .find(|entry| same_worktree_path(&entry.path, &canonical_home))
            .and_then(|entry| entry.project_key.clone());
        self.recent_projects
            .retain(|entry| !same_worktree_path(&entry.path, &canonical_home));
        self.recent_projects.insert(
            0,
            gwt::RecentProjectEntry {
                path: canonical_home.clone(),
                title: gwt::project_title_from_path(&canonical_home),
                kind: gwt::ProjectKind::Git,
                project_key,
                opened_at: Some(gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()),
                off_list: false,
            },
        );
        self.recent_projects.truncate(RECENT_PROJECTS_KEPT);
    }

    fn migration_detected_event_for(&self, tab: &ProjectTabRuntime) -> BackendEvent {
        BackendEvent::MigrationDetected {
            tab_id: tab.id.clone(),
            project_root: tab.project_root.display().to_string(),
            branch: read_head_branch(&tab.project_root),
            has_dirty: detect_dirty(&tab.project_root),
            locked_worktrees: detect_locked_worktrees(&tab.project_root),
            has_submodules: tab.project_root.join(".gitmodules").is_file(),
        }
    }

    /// What the page shows in place of the question about the layout: a change
    /// that is running, or one that stopped half way (FR-065).
    fn migration_state_event(
        &self,
        tab_id: &str,
        project_root: &Path,
        leftover: &gwt_core::migration::Leftover,
    ) -> Option<BackendEvent> {
        use gwt_core::migration::{Leftover, MigrationPhase};
        if let Some((phase, percent)) = self.migrations_running.get(project_root) {
            return Some(BackendEvent::MigrationProgress {
                tab_id: tab_id.to_string(),
                phase: phase.as_str().to_string(),
                percent: *percent,
            });
        }
        let (message, recovery) = match leftover {
            Leftover::None => return None,
            Leftover::Interrupted(snapshot) => (
                format!(
                    "gwt stopped while it changed how this folder is laid out. The files are safe in {}. Nothing starts here until they are put back.",
                    snapshot.backup_dir.display()
                ),
                "interrupted",
            ),
            Leftover::ByHand(backup) => (
                format!(
                    "gwt stopped while it changed how this folder is laid out, and cannot tell how to put it back. The files are safe in {}.",
                    backup.display()
                ),
                "by_hand",
            ),
        };
        Some(BackendEvent::MigrationError {
            tab_id: tab_id.to_string(),
            phase: MigrationPhase::Backup.as_str().to_string(),
            message,
            recovery: recovery.to_string(),
        })
    }

    /// SPEC-1934 US-6.1 broadcast variant: used by `open_project_path_events`
    /// to inform every connected frontend that a tab needs migration.
    #[cfg(test)]
    pub(crate) fn migration_detected_broadcasts(&self) -> Vec<OutboundEvent> {
        self.tabs
            .iter()
            .filter(|tab| tab.migration_pending)
            .map(|tab| {
                OutboundEvent::project(
                    self.project_key_for_tab(&tab.id).unwrap().clone(),
                    self.migration_detected_event_for(tab),
                )
            })
            .collect()
    }

    /// SPEC-1934 US-6.1 reply variant: used by `frontend_sync_events` so a
    /// freshly-connected frontend learns about pending migrations during
    /// state hydration without resending to other clients.
    pub(crate) fn migration_detected_replies(
        &self,
        client_id: &str,
        context: &ProjectContext,
    ) -> Vec<OutboundEvent> {
        self.tabs
            .iter()
            .filter(|tab| tab.id == context.tab_id && tab.migration_pending)
            .map(|tab| OutboundEvent::reply(client_id, self.migration_detected_event_for(tab)))
            .collect()
    }

    pub(crate) fn migration_recovery_replies(
        &self,
        client_id: &str,
        context: &ProjectContext,
    ) -> Vec<OutboundEvent> {
        self.tabs
            .iter()
            .filter(|tab| tab.id == context.tab_id && tab.migration_pending)
            .filter_map(|tab| {
                let leftover = gwt_core::migration::journal::leftover(&tab.project_root);
                self.migration_state_event(&tab.id, &tab.project_root, &leftover)
            })
            .map(|event| OutboundEvent::reply(client_id, event))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn select_project_tab_events(&mut self, tab_id: &str) -> Vec<OutboundEvent> {
        let Some(target_incarnation) = self.project_tab_incarnations.get(tab_id).cloned() else {
            return Vec::new();
        };
        let project_root = target_incarnation.project_root.clone();
        let context = self
            .project_context(tab_id)
            .expect("selected project context");
        #[cfg(test)]
        self.set_active_tab(tab_id.to_string());
        let request = self.reserve_project_navigation(
            ProjectNavigationSource::Switch {
                tab_id: tab_id.to_string(),
            },
            Some(target_incarnation),
        );
        let _ = self.persist();
        let request_for_worker = request.clone();
        let tab_id_for_worker = tab_id.to_string();
        let proxy = self.proxy.clone();
        let prepare_error = self
            .blocking_tasks
            .try_spawn(move || {
                proxy.send(UserEvent::ProjectNavigationPrepared(Box::new(
                    ProjectNavigationPrepared {
                        request: request_for_worker,
                        result: prepare_project_switch(tab_id_for_worker, project_root),
                        folder: None,
                    },
                )));
            })
            .err();
        if prepare_error.is_some()
            && self
                .pending_project_navigation
                .as_ref()
                .is_some_and(|pending| pending.id == request.id)
        {
            self.pending_project_navigation = None;
        }
        let mut events = vec![self.workspace_state_broadcast(&context)];
        events.extend(self.project_snapshot_broadcasts(&context));
        if let Some(error) = prepare_error {
            events.extend(self.project_open_error_events(&request.source, error));
        }
        events
    }

    /// Route explicit close requests before normal Project dispatch so stale
    /// connections receive a deterministic client-only error, even after close.
    pub(super) fn close_project_request_events(
        &mut self,
        client_id: &str,
        event: &FrontendEvent,
        scope: &super::ClientScope,
    ) -> Option<Vec<OutboundEvent>> {
        let (project_key, token) = match event {
            FrontendEvent::PreviewCloseProject { project_key, .. } => (project_key, None),
            FrontendEvent::ConfirmCloseProject { token, .. }
            | FrontendEvent::CancelCloseProject { token } => (&token.project_key, Some(token)),
            FrontendEvent::GetProjectExecutionStatus {
                project_key,
                operation_id,
            } => {
                let key = project_key.as_deref().or_else(|| match scope {
                    super::ClientScope::Project(key) => Some(key.as_str()),
                    _ => None,
                })?;
                if matches!(scope, super::ClientScope::Project(own) if own.as_str() != key) {
                    return Some(self.project_close_error(
                        client_id,
                        key,
                        "ForeignProject",
                        "Project status is scoped to its connection.",
                    ));
                }
                let context = self
                    .project_contexts()
                    .into_iter()
                    .find(|context| context.project_key.as_str() == key)?;
                let mut events = self.reconcile_project_choice(&context, operation_id.as_deref());
                events.push(OutboundEvent::reply(
                    client_id,
                    BackendEvent::ProjectExecutionStatus {
                        status: self.project_execution_status(&context, operation_id.as_deref()),
                    },
                ));
                return Some(events);
            }
            _ => return None,
        };
        let error = |runtime: &Self| {
            Some(runtime.project_close_error(
                client_id,
                project_key,
                "StaleCloseRequest",
                "Close request expired or unauthorized. Try Close Project again.",
            ))
        };
        if matches!(scope, super::ClientScope::Project(key) if key.as_str() != project_key) {
            return error(self);
        }
        let Some(context) = self
            .project_contexts()
            .into_iter()
            .find(|context| context.project_key.as_str() == project_key)
        else {
            return error(self);
        };
        if let Some(token) = token {
            let Some(state) = self.project_state(&context) else {
                return error(self);
            };
            if token.generation != context.generation
                || state.close_project_nonces.get(client_id) != Some(&token.nonce)
            {
                return error(self);
            }
            if matches!(event, FrontendEvent::CancelCloseProject { .. }) {
                let state = self.project_state_mut(&context).expect("current project");
                state.close_project_nonces.remove(client_id);
                state.project_views.previews.remove(client_id);
                return Some(Vec::new());
            }
            let Some(preview) = state.project_views.previews.get(client_id).cloned() else {
                return error(self);
            };
            let FrontendEvent::ConfirmCloseProject {
                choice,
                operation_id,
                expected_policy_revision,
                expected_view_set_revision,
                ..
            } = event
            else {
                unreachable!()
            };
            let Some(operation_id) = operation_id
                .as_ref()
                .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            else {
                return Some(self.project_close_error(
                    client_id,
                    project_key,
                    "ClientUpgradeRequired",
                    "Reload GWT: Close requires an operation identity and explicit revisions.",
                ));
            };
            if *expected_policy_revision != Some(preview.policy_revision)
                || *expected_view_set_revision != Some(preview.view_revision)
                || state.project_views.revision != preview.view_revision
            {
                return error(self);
            }
            if preview.choice_required && choice.is_none() {
                return Some(self.project_close_error(
                    client_id,
                    project_key,
                    "ClientUpgradeRequired",
                    "Reload GWT and choose Continue, Stop, or Cancel.",
                ));
            }
            if !preview.choice_required {
                let state = self.project_state_mut(&context).expect("current project");
                state.close_project_nonces.remove(client_id);
                state.project_views.previews.remove(client_id);
                return Some(self.detach_actual_project_view(&context, client_id, None, None));
            }
            return Some(self.execute_project_choice(
                &context,
                client_id,
                preview,
                token,
                choice.expect("explicit choice"),
                operation_id.clone(),
            ));
        }
        let project_wide = matches!(
            event,
            FrontendEvent::PreviewCloseProject {
                project_wide: true,
                ..
            }
        ) || matches!(scope, super::ClientScope::Hub);
        let tab = self.tabs.iter().find(|tab| tab.id == context.tab_id)?;
        let title = tab.title.clone();
        let running_agents =
            crate::runtime_support::collect_running_agents(&tab.workspace.persisted().windows);
        let policy_revision = gwt_core::project_execution_policy::load(&context.project_root)
            .map_or(0, |policy| policy.revision);
        let policy_corruption_digest =
            gwt::project_execution_policy::policy_corruption_digest(&context.project_root);
        let state = self.project_state_mut(&context)?;
        let view_count = state.project_views.view_count();
        let choice_required = project_wide || view_count <= 1;
        let view_set_revision = state.project_views.revision();
        let view_receipts = if project_wide {
            state.project_views.view_receipts()
        } else {
            state
                .project_views
                .view_receipts()
                .into_iter()
                .filter(|(client, _)| client == client_id)
                .collect()
        };
        let nonce = uuid::Uuid::new_v4().to_string();
        state
            .close_project_nonces
            .insert(client_id.into(), nonce.clone());
        state.project_views.previews.insert(
            client_id.into(),
            super::project_execution_policy::ClosePreview {
                policy_revision,
                view_revision: view_set_revision,
                choice_required,
                policy_corruption_digest,
                view_receipts,
            },
        );
        Some(vec![OutboundEvent::reply(
            client_id,
            BackendEvent::CloseProjectPreview {
                token: gwt::protocol::CloseProjectToken {
                    project_key: project_key.clone(),
                    generation: context.generation,
                    nonce,
                },
                title,
                running_agents,
                choice_required,
                policy_revision,
                view_set_revision,
                view_count,
                project_wide,
            },
        )])
    }

    #[cfg(test)]
    pub(crate) fn close_project_tab_events(&mut self, tab_id: &str) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context(tab_id) else {
            return Vec::new();
        };
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return Vec::new();
        };
        let closing_project_root = self.tabs[index].project_root.clone();

        let window_ids = self
            .tabs
            .get(index)
            .map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .iter()
                    .map(|window| combined_window_id(&tab.id, &window.id))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for window_id in &window_ids {
            self.queue_accepted_window_close_finalizer(
                window_id,
                Some(closing_project_root.clone()),
                true,
                None,
                None,
                super::ClosedWindow::default(),
            );
            self.forget_window_scoped_state(window_id);
        }

        self.tabs.remove(index);
        self.project_log_scopes.remove(tab_id);
        let project_still_open = self
            .tabs
            .iter()
            .any(|tab| same_worktree_path(&tab.project_root, &closing_project_root));
        self.discard_active_work_projection_for_closed_tab(
            tab_id,
            &closing_project_root,
            project_still_open,
        );
        self.project_tab_incarnations.remove(tab_id);
        self.refresh_project_state(tab_id);
        let _ = self.persist();
        vec![
            OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::ProjectClosed {
                    project_key: context.project_key.to_string(),
                },
            ),
            self.hub_state_broadcast(),
        ]
    }
}

#[cfg(test)]
mod first_order_tests {
    use super::*;
    use gwt::project_trust::noes_so_far;

    /// first-run-setup FR-026: only a project gwt has no record of waits, and
    /// opening it again never raises the wait anew.
    #[test]
    fn only_a_project_opened_for_the_first_time_waits_for_its_first_order() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        gwt::overall_pm::set_enabled(true).unwrap();
        let open = |name: &str| {
            let root = temp.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            assert!(gwt_core::process::hidden_command("git")
                .args(["init", "-q"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success());
            let target = resolve_project_target(&root).unwrap().project_root;
            (root, target)
        };
        let waits = |target: &Path| {
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(target))
                .unwrap()
                .start_gate
                .waits_for_first_order()
        };
        let prepare = |root: &Path| {
            assert!(prepare_project_open(root.to_path_buf(), temp.path().join("sessions")).is_ok());
        };

        let (root, target) = open("new");
        prepare(&root);
        assert!(waits(&target));

        let (root, target) = open("known");
        let path = gwt::scheduler_prefs_path_for_repo_path(&target);
        gwt::save_scheduler_prefs(&path, &gwt::SchedulerPrefs::default()).unwrap();
        prepare(&root);
        assert!(!waits(&target));

        // FR-048: a choice made before Start is saved first, and the project
        // is new all the same.
        let (root, target) = open("stopped");
        let choices = OpeningChoices {
            stopped: true,
            trusts_files: Some(true),
            ..OpeningChoices::default()
        };
        choices.save(&root, noes_so_far()).unwrap();
        prepare(&root);
        assert!(waits(&target));
        // FR-052: the answer to the last question counts, also when the rest
        // of what was chosen could not be saved.
        for trusted in [true, false] {
            let choices = OpeningChoices {
                base_branch: Some("missing".into()),
                trusts_files: Some(trusted),
                ..OpeningChoices::default()
            };
            gwt::project_trust::answer(&target, !trusted, noes_so_far()).unwrap();
            assert!(choices.save(&root, noes_so_far()).is_err());
            assert!(!gwt::project_trust::is_trusted(&target).unwrap());
        }
        // A yes from before the last no comes too late.
        let trusts = |trusted| OpeningChoices {
            trusts_files: Some(trusted),
            ..OpeningChoices::default()
        };
        let early = noes_so_far();
        trusts(false).save(&root, early).unwrap();
        assert!(trusts(true).save(&root, early).is_err());
        assert!(!gwt::project_trust::is_trusted(&target).unwrap());
        trusts(true).save(&root, noes_so_far()).unwrap();
        assert!(gwt::project_trust::is_trusted(&target).unwrap());
        std::fs::create_dir_all(root.join("src")).unwrap();
        for (folder, trusted) in [(root.clone(), false), (root.join("src"), true)] {
            trusts(trusted).save(&folder, noes_so_far()).unwrap();
            assert_eq!(
                gwt::project_trust::is_trusted(&target).unwrap(),
                trusted,
                "{}",
                folder.display()
            );
        }
        let path = gwt::scheduler_prefs_path_for_repo_path(&target);
        let prefs = gwt::load_scheduler_prefs(&path).unwrap();
        assert!(!prefs.enabled);
        assert!(prefs.person_stops.refusal(Some(true), None).is_some());
        let pm = gwt::pm_registry::pm_prefs_path_for_repo_path(&target);
        let pm = gwt::pm_registry::load_pm_prefs(&pm).unwrap();
        assert!(pm.settings.paused);
    }

    #[test]
    fn a_repository_of_this_computer_is_told_apart() {
        let list = r#"[{"full_name": "me/open", "html_url": "https://github.com/me/open",
            "default_branch": "main", "visibility": "private", "pushed_at": "2026-12-25T01:00:00Z"},
            {"full_name": "me/closed", "html_url": "https://github.com/me/closed"},
            {"full_name": "me/other", "html_url": "https://github.com/me/other"}]"#;
        let found = parse_github_repository_search_results(list).unwrap();
        assert_eq!(found[0].updated_at.as_deref(), Some("2026-12-25T01:00:00Z"));
        assert_eq!(found[0].default_branch.as_deref(), Some("main"));
        let key = |name: &str| {
            gwt_core::repo_hash::compute_repo_hash(&format!("https://github.com/me/{name}"))
        };
        let projects = ProjectsHere {
            open: vec![(PathBuf::from("open"), key("open"))],
            recent: vec![(PathBuf::from("closed"), Some(key("closed")))],
        };
        let marks = with_projects_here(found, projects)
            .into_iter()
            .map(|repository| (repository.project_key.is_some(), repository.open))
            .collect::<Vec<_>>();
        assert_eq!(marks, [(true, true), (true, false), (false, false)]);

        // A project that got its address later is found by it too.
        let kept = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(kept.path());
        let git = |arguments: &[&str]| {
            assert!(gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(kept.path())
                .args(arguments)
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "https://github.com/me/other"]);
        let own = gwt_core::repo_hash::compute_repo_hash("its own");
        let found = with_projects_here(
            parse_github_repository_search_results(list).unwrap(),
            ProjectsHere {
                open: vec![(kept.path().to_path_buf(), own.clone())],
                recent: Vec::new(),
            },
        );
        assert_eq!(found[2].project_key, Some(own.to_string()));
    }
}
