use super::*;

pub fn combined_window_id(tab_id: &str, raw_id: &str) -> String {
    format!("{tab_id}::{raw_id}")
}

#[cfg(test)]
pub fn should_auto_close_agent_window(
    active_agent_sessions: &HashMap<String, ActiveAgentSession>,
    window_id: &str,
    status: &WindowProcessStatus,
) -> bool {
    matches!(status, WindowProcessStatus::Stopped) && active_agent_sessions.contains_key(window_id)
}

pub fn close_window_from_workspace(
    tabs: &mut [ProjectTabRuntime],
    window_lookup: &mut HashMap<String, WindowAddress>,
    window_details: &mut HashMap<String, String>,
    id: &str,
) -> bool {
    let removed_via_lookup = window_lookup.get(id).cloned().is_some_and(|address| {
        tabs.iter_mut()
            .find(|tab| tab.id == address.tab_id)
            .is_some_and(|tab| tab.workspace.close_window(&address.raw_id))
    });
    // Issue #3629 AC-9: a window restored from an older app generation can
    // survive in a tab's workspace without a lookup entry (or with a stale
    // one). Resolve the combined `{tab_id}::{raw_id}` against the tabs
    // directly so close still lands instead of no-opping forever.
    let removed = removed_via_lookup
        || tabs.iter_mut().any(|tab| {
            id.strip_prefix(&format!("{}::", tab.id))
                .is_some_and(|raw_id| tab.workspace.close_window(raw_id))
        });
    if !removed {
        return false;
    }
    window_lookup.remove(id);
    window_details.remove(id);
    true
}

pub fn should_auto_start_restored_window(window: &gwt::PersistedWindowState) -> bool {
    // Issue #2942: a process window persisted in the workspace is one the user
    // did not explicitly close (closing removes it from the list), so it must
    // be restarted regardless of the paused `status` it carries after
    // `pause_process_windows_for_restore`. Agent panes are restored by the
    // resume path (which carries the native session id), so they are excluded
    // here and only non-agent process windows (e.g. Shell) launch fresh.
    window.preset.requires_process() && !window_is_agent_pane(window)
}

// SPEC-2013 FR-011: `cli::pane::is_agent_pane` と同じ判定 (`agent_id` 設定済み
// もしくは preset が Agent / Claude / Codex のいずれか) を runtime_support
// 側でも露出し、`ProjectTabView` 生成箇所から重複定義なく参照できるようにする。
pub fn window_is_agent_pane(window: &gwt::PersistedWindowState) -> bool {
    gwt::project_runtime::agent_dispatch::window_is_agent_pane(window)
}

// SPEC-2013 FR-011: agent preset の Running 窓だけを `RunningAgentSummary` に
// 集計する。`display_name` は cli/pane.rs と同じ優先順 (`dynamic_title` →
// `purpose_title` → `title`)、`branch` は `dynamic_title_detail` を best-effort
// で流用する (agent runtime が detail 行に branch / worktree subtitle を載せる
// 既存規約)。
pub fn collect_running_agents(
    windows: &[gwt::PersistedWindowState],
) -> Vec<gwt::RunningAgentSummary> {
    gwt::project_runtime::agent_dispatch::collect_running_agents(windows)
}

pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
pub fn workspace_view_for_tab(tab: &ProjectTabRuntime) -> gwt::WorkspaceView {
    gwt::WorkspaceView {
        windows: tab
            .workspace
            .persisted()
            .windows
            .iter()
            .cloned()
            .map(|mut window| {
                window.id = combined_window_id(&tab.id, &window.id);
                window
            })
            .collect(),
        work_items: Vec::new(),
        launches: Vec::new(),
        not_resumed: Vec::new(),
    }
}

#[cfg(test)]
pub fn app_state_view_from_parts(
    tabs: &[ProjectTabRuntime],
    active_tab_id: Option<&str>,
    recent_projects: &[gwt::RecentProjectEntry],
) -> gwt::AppStateView {
    gwt::AppStateView {
        app_version: current_app_version().to_string(),
        tabs: tabs
            .iter()
            .map(|tab| {
                let running_agents = collect_running_agents(&tab.workspace.persisted().windows);
                gwt::ProjectTabView {
                    id: tab.id.clone(),
                    project_key: gwt_core::paths::resolve_project_scope(&tab.project_root)
                        .hash
                        .to_string(),
                    title: tab.title.clone(),
                    project_root: tab.project_root.display().to_string(),
                    place_names: Vec::new(),
                    project_scope: gwt_core::paths::project_scope_hash(&tab.project_root)
                        .to_string(),
                    kind: tab.kind,
                    workspace: workspace_view_for_tab(tab),
                    running_agent_count: running_agents.len() as u32,
                    running_agents,
                    execution: None,
                }
            })
            .collect(),
        active_tab_id: active_tab_id.map(str::to_owned),
        recent_projects: recent_projects
            .iter()
            .map(|project| gwt::RecentProjectView {
                path: project.path.display().to_string(),
                title: project.title.clone(),
                kind: project.kind,
                opened_at: None,
                folder_gone: false,
                project_key: None,
            })
            .collect(),
    }
}

#[cfg(test)]
pub fn normalize_active_tab_id(
    tabs: &[ProjectTabRuntime],
    active_tab_id: Option<String>,
) -> Option<String> {
    let Some(active_tab_id) = active_tab_id else {
        return tabs.first().map(|tab| tab.id.clone());
    };
    if tabs.iter().any(|tab| tab.id == active_tab_id) {
        Some(active_tab_id)
    } else {
        tabs.first().map(|tab| tab.id.clone())
    }
}

pub fn dedupe_recent_projects(
    entries: Vec<gwt::RecentProjectEntry>,
) -> Vec<gwt::RecentProjectEntry> {
    let mut deduped: Vec<gwt::RecentProjectEntry> = Vec::new();
    for entry in entries {
        if deduped
            .iter()
            .any(|existing| same_worktree_path(&existing.path, &entry.path))
        {
            continue;
        }
        deduped.push(entry);
    }
    deduped
}

/// Issue #2867: Recent Projects は worktree path ではなく workspace home に
/// 正規化する。Bare layout なら bare repo の親 (例 `…/gwt`)、normal Git repo
/// なら repo root をそのまま返す。Git でない、または resolution に失敗した
/// 場合 (NonRepo、git 未インストール、不正パスなど) は入力 path をそのまま
/// 返す。タブ open 時の direct-pick semantics (worktree path で開く) には
/// 影響しない。Recent Projects 登録経路と persisted state load 経路の双方で
/// 使う。
pub use gwt::launch_runtime::normalize_recent_project_path;

/// Normalize every Recent Projects entry via [`normalize_recent_project_path`]
/// and re-derive its title when the path changes. Combine with
/// [`dedupe_recent_projects`] to collapse repeated worktrees down to a single
/// workspace home entry.
pub fn normalize_recent_projects(
    entries: Vec<gwt::RecentProjectEntry>,
) -> Vec<gwt::RecentProjectEntry> {
    entries
        .into_iter()
        .map(|mut entry| {
            let normalized = normalize_recent_project_path(&entry.path);
            if normalized != entry.path {
                entry.title = gwt::project_title_from_path(&normalized);
                entry.path = normalized;
            }
            entry
        })
        .collect()
}

/// Issue #1678: drop recent project entries whose folders were deleted. A
/// folder that is only out of reach stays (see [`recent_project_was_deleted`]).
/// Called once at load time so subsequent `persist()` writes a clean
/// list back. A separate function (rather than baked into `dedupe_*`) so
/// tests and callers can exercise the path predicate without filesystem.
///
/// One that was `open` when gwt ended stays this once, as a closed project, so
/// that its page can say why it is not open any more.
pub fn prune_missing_recent_projects(
    entries: Vec<gwt::RecentProjectEntry>,
    open: &[PathBuf],
) -> Vec<gwt::RecentProjectEntry> {
    prune_missing_recent_projects_with(entries, |path| {
        open.iter().any(|kept| kept == path) || !recent_project_was_deleted(path)
    })
}

/// Take the projects whose folder was moved or deleted off the open ones.
/// Returns the rest, and where those projects were. A folder that is only out
/// of reach stays open: its disk may be connected a moment later.
pub fn set_aside_projects_without_folder(
    tabs: Vec<gwt::PersistedSessionTabState>,
    recent: &[gwt::RecentProjectEntry],
) -> (Vec<gwt::PersistedSessionTabState>, Vec<PathBuf>) {
    let mut gone = Vec::new();
    let tabs = tabs
        .into_iter()
        .filter(|tab| {
            let left = tab.kind == gwt::ProjectKind::Git && repository_left(&tab.project_root);
            if !left && !matches!(tab.project_root.try_exists(), Ok(false)) {
                return true;
            }
            // The open folder can be a worktree inside the project's own.
            let place = recent
                .iter()
                .map(|entry| &entry.path)
                .filter(|path| tab.project_root.starts_with(path))
                .max_by_key(|path| path.components().count());
            match place {
                Some(place) if recent_project_was_deleted(place) || repository_left(place) => {
                    gone.push(place.clone());
                    false
                }
                _ => true,
            }
        })
        .collect();
    (tabs, gone)
}

/// The folder of a Git project is there, and its repository is not: a person
/// moved the repository out, and something else kept or made the folder again.
/// Opened as it is, it would be another, empty project without Git.
pub fn repository_left(path: &Path) -> bool {
    use gwt_core::repo_hash::{child_bare_repositories, resolve_git_dir};
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    let holds = |place: &Path| resolve_git_dir(place).is_some_and(|git_dir| git_dir.is_dir());
    !path.ancestors().any(holds)
        && child_bare_repositories(path).is_empty()
        && !entries.flatten().any(|entry| holds(&entry.path()))
}

/// Whether the project in the list is not at its place any more.
pub fn recent_project_left(project: &gwt::RecentProjectEntry) -> bool {
    recent_project_was_deleted(&project.path)
        || (project.kind == gwt::ProjectKind::Git && repository_left(&project.path))
}

/// Why the folder of a project could not be opened.
pub fn project_folder_state(path: &Path) -> gwt::ProjectFolderState {
    use gwt::ProjectFolderState as State;
    match path.try_exists() {
        Ok(false) if recent_project_was_deleted(path) => State::Gone,
        Ok(false) => State::Unreachable,
        Ok(true) => match std::fs::read_dir(path) {
            Ok(_) => State::Failed,
            // A file has taken its name.
            Err(_) if !path.is_dir() => State::Gone,
            Err(_) => State::NoAccess,
        },
        Err(_) => State::NoAccess,
    }
}

/// A missing folder is a deleted one only when the place that held it can still
/// be read and holds something else. An unplugged disk takes the parent with
/// it, or leaves its mount point empty.
pub fn recent_project_was_deleted(path: &Path) -> bool {
    if !matches!(path.try_exists(), Ok(false)) {
        return false;
    }
    path.parent()
        .and_then(|parent| std::fs::read_dir(parent).ok())
        .is_some_and(|mut entries| entries.next().is_some())
}

pub fn prune_missing_recent_projects_with(
    entries: Vec<gwt::RecentProjectEntry>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<gwt::RecentProjectEntry> {
    entries
        .into_iter()
        .filter(|entry| exists(&entry.path))
        .collect()
}

pub fn fallback_project_target(path: PathBuf) -> ProjectOpenTarget {
    ProjectOpenTarget {
        title: gwt::project_title_from_path(&path),
        project_root: path,
        kind: gwt::ProjectKind::NonRepo,
        needs_migration: false,
    }
}

pub fn resolve_project_target(path: &Path) -> Result<ProjectOpenTarget, String> {
    let canonical = dunce::canonicalize(path).map_err(|error| {
        format!(
            "failed to open project {}: {error}",
            gwt::home_path::shown(path)
        )
    })?;
    if !canonical.is_dir() {
        return Err(format!(
            "selected project is not a directory: {}",
            gwt::home_path::shown(&canonical)
        ));
    }
    let title = gwt::project_title_from_path(&canonical);

    let (project_root, kind, needs_migration) = match gwt_git::detect_repo_type(&canonical) {
        gwt_git::RepoType::Normal {
            path: root,
            needs_migration,
        } => (
            dunce::canonicalize(root).unwrap_or_else(|_| canonical.clone()),
            gwt::ProjectKind::Git,
            needs_migration,
        ),
        gwt_git::RepoType::Bare {
            develop_worktree: Some(worktree),
        } => (
            dunce::canonicalize(worktree).unwrap_or_else(|_| canonical.clone()),
            gwt::ProjectKind::Git,
            false,
        ),
        gwt_git::RepoType::Bare {
            develop_worktree: None,
        } => (
            canonical.clone(),
            gwt::ProjectKind::Git,
            // Without its `.git`, a folder whose change stopped near the end
            // looks like one that is done.
            !matches!(
                gwt_core::migration::journal::leftover(&canonical),
                gwt_core::migration::Leftover::None
            ),
        ),
        gwt_git::RepoType::NonRepo => (canonical.clone(), gwt::ProjectKind::NonRepo, false),
    };

    Ok(ProjectOpenTarget {
        // gwt made the overall PM's place itself, and works in it as it is.
        needs_migration: needs_migration && !gwt::overall_pm::is_home(&project_root),
        title,
        project_root,
        kind,
    })
}

pub use gwt::launch_runtime::normalize_branch_name;

pub fn synthetic_branch_entry(branch_name: &str) -> BranchListEntry {
    BranchListEntry {
        name: branch_name.to_string(),
        scope: gwt::BranchScope::Local,
        is_head: false,
        upstream: None,
        ahead: 0,
        behind: 0,
        last_commit_date: None,
        cleanup_ready: true,
        cleanup: gwt::BranchCleanupInfo::default(),
        resume: gwt::BranchResumeInfo::unavailable(),
        start_work_eligibility: None,
    }
}

pub fn knowledge_kind_for_preset(preset: WindowPreset) -> Option<KnowledgeKind> {
    match preset {
        WindowPreset::Settings | WindowPreset::Issue | WindowPreset::Scheduler => {
            Some(KnowledgeKind::Issue)
        }
        WindowPreset::Spec => Some(KnowledgeKind::Issue),
        _ => None,
    }
}

/// Resolve the on-disk worktree path for `branch_name` (FR-PERF-002).
///
/// Earlier revisions probed `git branch --show-current` first as a fast path
/// when the requested branch happened to be checked out at `repo_path`.
/// `WorktreeManager::list` is authoritative for that information, so the
/// extra spawn was pure overhead on Windows (one `CreateProcess` +
/// Defender scan per Launch Wizard open). The current implementation skips
/// `current_git_branch` entirely and relies on the worktree list.
#[cfg(test)]
pub fn branch_worktree_path(repo_path: &Path, branch_name: &str) -> Option<PathBuf> {
    let main_repo_path = gwt_git::worktree::main_worktree_root(repo_path).ok()?;
    branch_worktree_path_for(&main_repo_path, branch_name)
}

/// Like [`branch_worktree_path`] but starts from a pre-resolved
/// `main_repo_path`, so the caller can re-use a cached value across multiple
/// Launch Wizard / Start Work / Resume Workspace invocations (FR-PERF-003).
/// Windows pays a hefty `CreateProcess` cost per `git.exe` spawn; reusing the
/// `git rev-parse --git-common-dir` resolution that `branch_worktree_path`
/// would otherwise perform halves the cold-open git spawn count for branch
/// resolution.
#[cfg(test)]
pub fn branch_worktree_path_for(main_repo_path: &Path, branch_name: &str) -> Option<PathBuf> {
    let manager = gwt_git::WorktreeManager::new(main_repo_path);
    let mut worktrees = manager.list().ok()?;
    if let Some(path) = usable_worktree_path_for_branch(&worktrees, branch_name) {
        return Some(path);
    }
    if worktrees_have_stale_branch_entry(&worktrees, branch_name) {
        manager.prune().ok()?;
        worktrees = manager.list().ok()?;
        return usable_worktree_path_for_branch(&worktrees, branch_name);
    }
    None
}

#[cfg(test)]
pub use gwt::launch_runtime::{
    first_available_worktree_path, suffixed_worktree_path, worktree_path_is_occupied,
    worktrees_have_stale_branch_entry,
};
pub use gwt::launch_runtime::{
    intake_hook_config_is_disposable, local_branch_exists, origin_remote_ref, same_worktree_path,
    usable_worktree_path_for_branch,
};

pub use gwt::launch_runtime::current_git_branch;

#[cfg(test)]
pub fn spawn_env() -> HashMap<String, String> {
    let (env, _) =
        gwt_agent::LaunchEnvironment::from_base_env(gwt_agent::environment::host_process_env())
            .into_parts();
    env
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontDoorRoute {
    Gui,
    RepoBackedCli,
    DetachedCli,
    /// SPEC #2920 Q9: `gwt serve` / `gwt --headless` verbs were removed in
    /// v10.0.0 (supersede of SPEC-1942 US-14). `main()` matches this
    /// variant first, writes the usage hint, and exits with code 2 — no
    /// embedded server is bootstrapped on this route anymore.
    LegacyServeUsageHint,
    /// Issue #2791: `gwt --help` / `gwt -h`. `main()` prints the help text to
    /// stdout and exits 0 before any GUI bootstrap.
    Help,
    /// Issue #2791: `gwt --version` / `gwt -V`. `main()` prints
    /// `gwt <version>` to stdout and exits 0 before any GUI bootstrap.
    Version,
}

pub fn front_door_route(argv: &[String]) -> FrontDoorRoute {
    match argv.get(1).map(String::as_str) {
        Some("issue" | "pr" | "actions") => FrontDoorRoute::RepoBackedCli,
        Some("serve" | "--headless") => FrontDoorRoute::LegacyServeUsageHint,
        Some(top_verb) if gwt::cli::should_dispatch_cli(argv) => {
            debug_assert!(matches!(
                top_verb,
                "board"
                    | "index"
                    | "hook"
                    | "discuss"
                    | "plan"
                    | "build"
                    | "update"
                    | "__internal"
                    | "memory"
                    | "lessons"
                    | "discussion"
                    | "register"
                    | "daemon"
                    | "workspace"
                    | "work"
                    | "pane"
                    | "open"
            ));
            FrontDoorRoute::DetachedCli
        }
        // Only the GUI launch shape reaches here; CLI verbs above keep their
        // own `--help` handling.
        _ => {
            let flags = || argv.iter().skip(1).map(String::as_str);
            if flags().any(|arg| matches!(arg, "--help" | "-h")) {
                FrontDoorRoute::Help
            } else if flags().any(|arg| matches!(arg, "--version" | "-V")) {
                FrontDoorRoute::Version
            } else {
                FrontDoorRoute::Gui
            }
        }
    }
}

/// SPEC #2920 Q9: canonical stderr message emitted when a caller still
/// invokes the removed `gwt serve` / `gwt --headless` verbs. Exposed so
/// regression tests and `main()` share the exact same string.
pub const LEGACY_SERVE_USAGE_HINT: &str =
    "gwt: `gwt serve` / `gwt --headless` have been removed in v10.0.0 (SPEC #2920). Use `gwt --no-tray --no-open` instead.";

#[cfg(windows)]
pub(crate) fn attach_parent_console_for_cli() {
    windows_console::attach_parent_console_for_cli();
}

#[cfg(not(windows))]
pub fn attach_parent_console_for_cli() {}

pub fn run_cli(argv: &[String]) -> io::Result<()> {
    match front_door_route(argv) {
        FrontDoorRoute::RepoBackedCli => {
            let repo_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let (owner, repo) = match resolve_repo_coordinates() {
                Some(coords) => coords,
                None => {
                    eprintln!(
                        "gwt {}: could not resolve GitHub owner/repo from the current git remote",
                        argv.get(1).map(String::as_str).unwrap_or("issue")
                    );
                    std::process::exit(2);
                }
            };
            let mut env = gwt::cli::DefaultCliEnv::new(&owner, &repo, repo_path);
            std::process::exit(gwt::cli::dispatch(&mut env, argv));
        }
        FrontDoorRoute::DetachedCli => {
            let mut env = gwt::cli::DefaultCliEnv::new_for_hooks();
            std::process::exit(gwt::cli::dispatch(&mut env, argv));
        }
        // Gui, LegacyServeUsageHint, Help and Version are handled by
        // `main()`; `run_cli` itself only dispatches verbs that exit the
        // process.
        FrontDoorRoute::Gui
        | FrontDoorRoute::LegacyServeUsageHint
        | FrontDoorRoute::Help
        | FrontDoorRoute::Version => Ok(()),
    }
}

#[cfg(windows)]
mod windows_console {
    use std::{
        ffi::{c_void, OsStr},
        os::windows::ffi::OsStrExt,
        ptr,
    };

    type Handle = *mut c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;

    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: Handle,
        ) -> Handle;
        fn GetStdHandle(n_std_handle: u32) -> Handle;
        fn SetStdHandle(n_std_handle: u32, h_handle: Handle) -> i32;
    }

    pub(super) fn attach_parent_console_for_cli() {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            restore_standard_handle(STD_INPUT_HANDLE, "CONIN$", GENERIC_READ);
            restore_standard_handle(STD_OUTPUT_HANDLE, "CONOUT$", GENERIC_WRITE);
            restore_standard_handle(STD_ERROR_HANDLE, "CONOUT$", GENERIC_WRITE);
        }
    }

    unsafe fn restore_standard_handle(kind: u32, device: &str, access: u32) {
        if !is_invalid_handle(GetStdHandle(kind)) {
            return;
        }

        let device = wide_null(device);
        let handle = CreateFileW(
            device.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null_mut(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if !is_invalid_handle(handle) {
            let _ = SetStdHandle(kind, handle);
        }
    }

    fn is_invalid_handle(handle: Handle) -> bool {
        handle.is_null() || handle as isize == -1
    }

    fn wide_null(value: &str) -> Vec<u16> {
        OsStr::new(value).encode_wide().chain([0]).collect()
    }
}

pub fn resolve_repo_coordinates() -> Option<(String, String)> {
    // Issue #2054: support multi-remote git repos where `origin` points at a
    // local mirror and the GitHub URL lives under a different remote name.
    // Resolution order:
    //   1. `GWT_GITHUB_REPO=owner/name` direct override
    //   2. `GWT_REMOTE=<name>` selects the remote to read
    //   3. `origin` remote URL (legacy default)
    //   4. Scan all remotes and pick the first GitHub URL we find
    select_repo_coordinates(&load_remote_urls(), &repo_env_overrides())
}

/// Pure resolver kept independent of git invocation so it can be unit-tested
/// against synthetic remote fixtures.
pub fn select_repo_coordinates(
    remotes: &[(String, String)],
    overrides: &RepoEnvOverrides,
) -> Option<(String, String)> {
    if let Some(direct) = overrides
        .github_repo
        .as_deref()
        .and_then(parse_owner_repo_pair)
    {
        return Some(direct);
    }

    if let Some(name) = overrides.remote.as_deref() {
        if let Some((_, url)) = remotes
            .iter()
            .find(|(remote_name, _)| remote_name.as_str() == name)
        {
            if let Some(parsed) = parse_github_remote_url(url) {
                return Some(parsed);
            }
        }
    }

    if let Some((_, url)) = remotes.iter().find(|(name, _)| name.as_str() == "origin") {
        if let Some(parsed) = parse_github_remote_url(url) {
            return Some(parsed);
        }
    }

    remotes
        .iter()
        .find_map(|(_, url)| parse_github_remote_url(url))
}

#[derive(Debug, Clone, Default)]
pub struct RepoEnvOverrides {
    pub github_repo: Option<String>,
    pub remote: Option<String>,
}

fn repo_env_overrides() -> RepoEnvOverrides {
    RepoEnvOverrides {
        github_repo: std::env::var("GWT_GITHUB_REPO")
            .ok()
            .filter(|v| !v.is_empty()),
        remote: std::env::var("GWT_REMOTE").ok().filter(|v| !v.is_empty()),
    }
}

fn load_remote_urls() -> Vec<(String, String)> {
    let output = gwt_core::process::hidden_command("git")
        .args(["remote", "-v"])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_git_remote_v(&String::from_utf8_lossy(&output.stdout))
}

pub fn parse_git_remote_v(text: &str) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let Some(url) = parts.next() else { continue };
        // The third token is "(fetch)" / "(push)". `git remote -v` lists each
        // remote twice; dedupe so callers see a single entry per name.
        if !seen.insert(name.to_string()) {
            continue;
        }
        out.push((name.to_string(), url.to_string()));
    }
    out
}

fn parse_owner_repo_pair(value: &str) -> Option<(String, String)> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.splitn(2, '/');
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim().trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

pub fn parse_github_remote_url(url: &str) -> Option<(String, String)> {
    // The shared parser does not know the retired `git://` form.
    if let Some(path) = url.strip_prefix("git://github.com/") {
        return gwt::scheduler_worker::parse_github_remote_url(&format!(
            "https://github.com/{path}"
        ));
    }
    gwt::scheduler_worker::parse_github_remote_url(url)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        front_door_route, intake_hook_config_is_disposable, knowledge_kind_for_preset,
        FrontDoorRoute,
    };
    use gwt::WindowPreset;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(std::string::ToString::to_string).collect()
    }

    #[test]
    fn intake_hook_config_disposable_only_for_present_generated_configs() {
        let dir = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let worktree = dir.path();

        // Unrelated path → never handled here.
        assert!(!intake_hook_config_is_disposable(worktree, "tasks/todo.md"));

        // A reported hook path that does not exist = a tracked deletion → keep
        // (codex #3238), never treat as disposable.
        assert!(!intake_hook_config_is_disposable(
            worktree,
            ".claude/settings.local.json"
        ));

        // A present, purely gwt-generated hook config → disposable.
        std::fs::create_dir_all(worktree.join(".claude")).unwrap();
        gwt_skills::generate_settings_local(worktree).unwrap();
        assert!(intake_hook_config_is_disposable(
            worktree,
            ".claude/settings.local.json"
        ));

        // A user edit to it → keep.
        std::fs::write(
            worktree.join(".claude/settings.local.json"),
            "{\"permissions\":{\"allow\":[\"*\"]}}",
        )
        .unwrap();
        assert!(!intake_hook_config_is_disposable(
            worktree,
            ".claude/settings.local.json"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn intake_hook_config_disposable_rejects_symlinked_generated_config() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        gwt_skills::generate_codex_hooks_for_mode(
            &worktree,
            gwt_skills::CodexHookDiscoveryMode::WorktreeLocal,
        )
        .unwrap();
        let hooks = worktree.join(".codex/hooks.json");
        assert!(
            intake_hook_config_is_disposable(&worktree, ".codex/hooks.json"),
            "a regular pure generated Codex config remains disposable"
        );
        let external = dir.path().join("external-hooks.json");
        std::fs::rename(&hooks, &external).unwrap();
        let external_bytes = std::fs::read(&external).unwrap();
        symlink(&external, &hooks).unwrap();
        let original_target = std::fs::read_link(&hooks).unwrap();

        assert!(
            !intake_hook_config_is_disposable(&worktree, ".codex/hooks.json"),
            "a symlink is never disposable even when its target has pure generated bytes"
        );
        assert!(std::fs::symlink_metadata(&hooks)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_link(&hooks).unwrap(), original_target);
        assert_eq!(std::fs::read(&external).unwrap(), external_bytes);
    }

    #[test]
    fn front_door_route_keeps_gui_launch_for_empty_and_repo_path_argv() {
        for args in [
            argv(&["gwt"]),
            argv(&["gwt", "E:/gwt/repo"]),
            argv(&["gwt", "."]),
        ] {
            assert_eq!(front_door_route(&args), FrontDoorRoute::Gui);
            assert!(
                !gwt::cli::should_dispatch_cli(&args),
                "GUI launch argv must not fall through to CLI dispatch: {args:?}"
            );
        }
    }

    #[test]
    fn front_door_route_keeps_repo_backed_issue_pr_and_actions_commands_on_cli_path() {
        for args in [
            argv(&["gwt", "issue", "spec", "1784", "--section", "tasks"]),
            argv(&["gwt", "issue", "view", "1784", "--refresh"]),
            argv(&["gwt", "pr", "current"]),
            argv(&["gwt", "actions", "logs", "--run", "101"]),
        ] {
            assert_eq!(front_door_route(&args), FrontDoorRoute::RepoBackedCli);
            assert!(
                gwt::cli::should_dispatch_cli(&args),
                "repo-backed tooling must stay on the CLI path: {args:?}"
            );
        }
    }

    #[test]
    fn front_door_route_keeps_detached_helper_commands_on_cli_path() {
        for args in [
            argv(&["gwt", "board", "show", "--json"]),
            argv(&["gwt", "hook", "runtime-state", "PreToolUse"]),
            argv(&["gwt", "discuss", "resolve", "--proposal", "Resume"]),
            argv(&["gwt", "plan", "start", "--spec", "1935"]),
            argv(&["gwt", "build", "complete", "--spec", "1935"]),
            argv(&["gwt", "update", "--check"]),
            argv(&["gwt", "__internal", "daemon-hook", "forward"]),
        ] {
            assert_eq!(front_door_route(&args), FrontDoorRoute::DetachedCli);
            assert!(
                gwt::cli::should_dispatch_cli(&args),
                "non-GUI helper tooling must stay on the CLI path: {args:?}"
            );
        }
    }

    #[test]
    fn legacy_spec_preset_uses_unified_issue_knowledge_kind() {
        assert_eq!(
            knowledge_kind_for_preset(WindowPreset::Spec),
            Some(gwt::KnowledgeKind::Issue)
        );
    }

    #[test]
    fn settings_preset_hosts_issue_knowledge() {
        assert_eq!(
            knowledge_kind_for_preset(WindowPreset::Settings),
            Some(gwt::KnowledgeKind::Issue)
        );
    }

    #[test]
    fn legacy_scheduler_preset_uses_unified_issue_knowledge_kind() {
        assert_eq!(
            knowledge_kind_for_preset(WindowPreset::Scheduler),
            Some(gwt::KnowledgeKind::Issue)
        );
    }

    // SPEC #2920 Q9 (supersede of SPEC-1942 US-14): `gwt serve` is removed in
    // v10. Routing must surface a `LegacyServeUsageHint` so `main()` can write
    // the canonical hint and exit 2 instead of bootstrapping the server stack.
    #[test]
    fn front_door_route_routes_serve_subcommand_to_legacy_usage_hint() {
        for args in [
            argv(&["gwt", "serve"]),
            argv(&["gwt", "serve", "--port", "8787"]),
            argv(&["gwt", "serve", "--bind", "0.0.0.0", "--open"]),
        ] {
            assert_eq!(
                front_door_route(&args),
                FrontDoorRoute::LegacyServeUsageHint
            );
            assert!(
                !gwt::cli::should_dispatch_cli(&args),
                "removed serve must not fall through to CLI dispatch: {args:?}"
            );
        }
    }

    // SPEC #2920 Q9: `gwt --headless` is removed alongside `gwt serve`. Both
    // forms must resolve to the same usage-hint route so the canonical message
    // is shown regardless of which legacy spelling the caller used.
    #[test]
    fn front_door_route_routes_dash_dash_headless_flag_to_legacy_usage_hint() {
        for args in [
            argv(&["gwt", "--headless"]),
            argv(&["gwt", "--headless", "--port", "8787"]),
            argv(&["gwt", "--headless", "--bind", "0.0.0.0"]),
        ] {
            assert_eq!(
                front_door_route(&args),
                FrontDoorRoute::LegacyServeUsageHint
            );
            assert!(
                !gwt::cli::should_dispatch_cli(&args),
                "removed --headless must not fall through to CLI dispatch: {args:?}"
            );
        }
    }

    // Issue #2791: help / version flags must print and exit instead of
    // reaching the tray argv parser (`--help` was an unknown flag, `-h` a
    // positional that started the GUI).
    #[test]
    fn front_door_route_routes_help_and_version_flags_before_gui_launch() {
        for args in [
            argv(&["gwt", "--help"]),
            argv(&["gwt", "-h"]),
            argv(&["gwt", "--no-tray", "--help"]),
        ] {
            assert_eq!(front_door_route(&args), FrontDoorRoute::Help);
        }
        for args in [
            argv(&["gwt", "--version"]),
            argv(&["gwt", "-V"]),
            argv(&["gwt", "--no-tray", "-V"]),
        ] {
            assert_eq!(front_door_route(&args), FrontDoorRoute::Version);
        }
        // CLI verbs keep their own `--help` handling.
        assert_eq!(
            front_door_route(&argv(&["gwt", "update", "--help"])),
            FrontDoorRoute::DetachedCli
        );
    }

    #[test]
    fn resolve_project_target_marks_needs_migration_for_normal_repo() {
        // SPEC-1934 US-6 / FR-019: Normal Git layout must propagate the
        // migration flag so the GUI can show the confirmation modal at startup.
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        gwt_core::process::hidden_command("git")
            .args(["init", tmp.path().to_str().unwrap()])
            .output()
            .expect("git init");

        let target = super::resolve_project_target(tmp.path()).expect("normal target");
        assert_eq!(target.kind, gwt::ProjectKind::Git);
        assert!(
            target.needs_migration,
            "Normal Git layout must surface needs_migration=true"
        );
    }

    #[test]
    fn resolve_project_target_does_not_request_migration_for_worktree_marker() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let bare = tmp.path().join("repo.git");
        let worktree = tmp.path().join("feature");
        std::fs::create_dir_all(bare.join("worktrees").join("feature")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            "gitdir: ../repo.git/worktrees/feature\n",
        )
        .unwrap();

        let target = super::resolve_project_target(&worktree).expect("worktree target");

        assert_eq!(target.kind, gwt::ProjectKind::Git);
        assert_eq!(target.project_root, dunce::canonicalize(&worktree).unwrap());
        assert!(
            !target.needs_migration,
            "linked worktree markers must not be treated as Normal Git migration targets"
        );
    }

    #[test]
    fn fallback_project_target_does_not_set_needs_migration() {
        let target =
            super::fallback_project_target(std::path::PathBuf::from("/tmp/_does_not_exist"));
        assert!(!target.needs_migration);
    }

    #[test]
    fn resolve_project_target_for_bare_layout_does_not_request_migration() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let bare = tmp.path().join("repo.git");
        gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare.to_str().unwrap()])
            .output()
            .expect("git init bare");

        let target = super::resolve_project_target(tmp.path()).expect("bare target");
        assert_eq!(
            target.kind,
            gwt::ProjectKind::Git,
            "Bare repo containers without a default worktree must open as Git projects with Workspace Home"
        );
        assert!(
            !target.needs_migration,
            "Bare layout must not request migration"
        );
    }

    // -------------------------------------------------------------------
    // SPEC-1934 2026-05-20 Update: Open Project Auto-Select Retraction
    // US-7 / US-8 / FR-050 / FR-052 / SC-034..SC-037
    // -------------------------------------------------------------------

    fn make_worktree_marker(parent: &std::path::Path, name: &str) -> std::path::PathBuf {
        let worktree = parent.join(name);
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: ../repo.git/worktrees/{name}\n"),
        )
        .unwrap();
        std::fs::create_dir_all(parent.join("repo.git").join("worktrees").join(name)).unwrap();
        worktree
    }

    #[test]
    fn resolve_project_target_opens_workspace_home_for_bare_with_develop_worktree() {
        // SC-034: workspace_home (= parent dir) を Open Project で選んだとき、
        // `develop` worktree が存在しても auto-select せず、workspace_home を
        // project_root として返す。これにより Workspace Overview が hub になる。
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let bare_dir = tmp.path().join("repo.git");
        gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_dir.to_str().unwrap()])
            .output()
            .expect("git init bare");
        let _develop = make_worktree_marker(tmp.path(), "develop");

        let target = super::resolve_project_target(tmp.path()).expect("bare workspace home target");

        assert_eq!(target.kind, gwt::ProjectKind::Git);
        assert!(!target.needs_migration);
        assert_eq!(
            target.project_root,
            dunce::canonicalize(tmp.path()).unwrap(),
            "Open Project on workspace home must not redirect to develop worktree (SC-034)"
        );
    }

    #[test]
    fn resolve_project_target_respects_direct_worktree_pick_under_bare() {
        // SC-035: user が worktree dir を直接 Open Project で指定した場合は、
        // workspace_home に rebasing せずその worktree を開く。
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let bare_dir = tmp.path().join("repo.git");
        gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_dir.to_str().unwrap()])
            .output()
            .expect("git init bare");
        let develop = make_worktree_marker(tmp.path(), "develop");

        let target = super::resolve_project_target(&develop).expect("direct worktree target");

        assert_eq!(target.kind, gwt::ProjectKind::Git);
        assert!(!target.needs_migration);
        assert_eq!(
            target.project_root,
            dunce::canonicalize(&develop).unwrap(),
            "Direct worktree pick must be honored, not rebased to workspace home (SC-035)"
        );
    }

    #[test]
    fn resolve_project_target_handles_bare_without_any_worktree() {
        // SC-036: bare のみで worktree 0 件 (Clone Project 直後の状態) でも
        // workspace_home を Git project として返す。empty state は Workspace
        // Overview 側で描画する。
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let bare_dir = tmp.path().join("repo.git");
        gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_dir.to_str().unwrap()])
            .output()
            .expect("git init bare");

        let target = super::resolve_project_target(tmp.path()).expect("bare-only target");

        assert_eq!(target.kind, gwt::ProjectKind::Git);
        assert!(!target.needs_migration);
        assert_eq!(
            target.project_root,
            dunce::canonicalize(tmp.path()).unwrap(),
            "Bare-only workspace home must open Workspace Overview (SC-036)"
        );
    }

    #[test]
    fn resolve_project_target_does_not_recreate_after_worktree_remove() {
        // SC-037: develop worktree が削除された状態でも auto-repair / auto-create
        // しない。bare layout のまま workspace_home を返す。
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let bare_dir = tmp.path().join("repo.git");
        gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_dir.to_str().unwrap()])
            .output()
            .expect("git init bare");

        let before = super::resolve_project_target(tmp.path()).expect("first resolve");
        assert_eq!(
            before.project_root,
            dunce::canonicalize(tmp.path()).unwrap()
        );
        assert!(
            !tmp.path().join("develop").exists(),
            "resolve must not create develop worktree side-effects (SC-037)"
        );

        let after = super::resolve_project_target(tmp.path()).expect("second resolve");
        assert_eq!(after.project_root, before.project_root);
        assert!(
            !tmp.path().join("develop").exists(),
            "repeated resolve must remain idempotent and side-effect free"
        );
    }

    // -------------------------------------------------------------------
    // Issue #2054: gwt pr remote resolution must tolerate non-GitHub
    // `origin` and explicit env overrides.
    // -------------------------------------------------------------------

    fn s(value: &str) -> String {
        value.to_string()
    }

    fn remotes(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(name, url)| (s(name), s(url))).collect()
    }

    #[test]
    fn select_repo_coordinates_prefers_origin_when_it_is_github() {
        let coords = super::select_repo_coordinates(
            &remotes(&[
                ("origin", "https://github.com/akiojin/gwt"),
                ("upstream", "https://github.com/anthropics/example"),
            ]),
            &super::RepoEnvOverrides::default(),
        );
        assert_eq!(coords, Some((s("akiojin"), s("gwt"))));
    }

    #[test]
    fn select_repo_coordinates_reads_ssh_and_git_urls() {
        for url in [
            "ssh://git@github.com/owner/repo.git",
            "git://github.com/owner/repo.git",
        ] {
            let coords = super::select_repo_coordinates(
                &remotes(&[("origin", url)]),
                &super::RepoEnvOverrides::default(),
            );
            assert_eq!(coords, Some((s("owner"), s("repo"))), "{url}");
        }
    }

    #[test]
    fn select_repo_coordinates_falls_back_to_other_remote_when_origin_is_local_mirror() {
        // The exact scenario from issue #2054: origin points at a local bare
        // mirror, and the actual GitHub URL is registered under a different
        // remote name (here `github`).
        let coords = super::select_repo_coordinates(
            &remotes(&[
                ("origin", "E:/llmlb/llmlb.git"),
                ("github", "https://github.com/akiojin/llmlb"),
            ]),
            &super::RepoEnvOverrides::default(),
        );
        assert_eq!(coords, Some((s("akiojin"), s("llmlb"))));
    }

    #[test]
    fn select_repo_coordinates_honours_remote_env_override() {
        // GWT_REMOTE=upstream should redirect resolution even if origin is a
        // perfectly valid GitHub URL.
        let coords = super::select_repo_coordinates(
            &remotes(&[
                ("origin", "https://github.com/akiojin/gwt"),
                ("upstream", "git@github.com:anthropics/example.git"),
            ]),
            &super::RepoEnvOverrides {
                github_repo: None,
                remote: Some(s("upstream")),
            },
        );
        assert_eq!(coords, Some((s("anthropics"), s("example"))));
    }

    #[test]
    fn select_repo_coordinates_honours_github_repo_env_override() {
        // GWT_GITHUB_REPO trumps every remote; useful when no GitHub remote
        // is registered locally but the user knows the slug.
        let coords = super::select_repo_coordinates(
            &remotes(&[("origin", "E:/llmlb/llmlb.git")]),
            &super::RepoEnvOverrides {
                github_repo: Some(s("akiojin/llmlb")),
                remote: None,
            },
        );
        assert_eq!(coords, Some((s("akiojin"), s("llmlb"))));
    }

    #[test]
    fn select_repo_coordinates_returns_none_when_no_github_remote_or_override() {
        let coords = super::select_repo_coordinates(
            &remotes(&[
                ("origin", "E:/llmlb/llmlb.git"),
                ("backup", "/srv/git/llmlb.git"),
            ]),
            &super::RepoEnvOverrides::default(),
        );
        assert_eq!(coords, None);
    }

    /// Issue #4535 AC-5: startup restores every unique project workspace, so
    /// the auto-start rule is what keeps that from spawning one agent process
    /// per restored project. Agent panes stay dormant and are revived only by
    /// the resume path; a Shell pane the user never closed still comes back.
    #[test]
    fn restored_agent_panes_never_auto_start_while_shell_panes_do() {
        let restored = |preset: WindowPreset, agent_id: Option<&str>| {
            let mut window = gwt::default_workspace_state().windows.remove(0);
            window.preset = preset;
            window.agent_id = agent_id.map(str::to_string);
            // Exactly what `pause_process_windows_for_restore` leaves behind.
            window.status = gwt::WindowState::Stopped;
            window
        };

        for preset in [
            WindowPreset::Agent,
            WindowPreset::Claude,
            WindowPreset::Codex,
        ] {
            assert!(
                !super::should_auto_start_restored_window(&restored(preset, None)),
                "a restored {preset:?} pane must not spawn its agent process at startup"
            );
        }
        assert!(
            !super::should_auto_start_restored_window(&restored(
                WindowPreset::Shell,
                Some("agent-1")
            )),
            "an agent-occupied pane is an agent pane whatever its preset says"
        );
        assert!(
            super::should_auto_start_restored_window(&restored(WindowPreset::Shell, None)),
            "a Shell pane the user never closed must still come back"
        );
    }

    #[test]
    fn prune_missing_recent_projects_drops_entries_whose_paths_are_gone() {
        // Issue #1678: stale entries must be removed before the next persist
        // round-trip so disk state stops referring to deleted projects.
        let exists_paths: std::collections::HashSet<String> = ["/tmp/exists-a", "/tmp/exists-b"]
            .iter()
            .map(|p| (*p).to_string())
            .collect();
        let entries = vec![
            gwt::RecentProjectEntry {
                path: PathBuf::from("/tmp/exists-a"),
                title: "alive a".to_string(),
                kind: gwt::ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
            gwt::RecentProjectEntry {
                path: PathBuf::from("/tmp/missing-x"),
                title: "deleted x".to_string(),
                kind: gwt::ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
            gwt::RecentProjectEntry {
                path: PathBuf::from("/tmp/exists-b"),
                title: "alive b".to_string(),
                kind: gwt::ProjectKind::Bare,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
        ];

        let pruned = super::prune_missing_recent_projects_with(entries, |path| {
            exists_paths.contains(&path.to_string_lossy().to_string())
        });

        assert_eq!(pruned.len(), 2);
        assert_eq!(pruned[0].title, "alive a");
        assert_eq!(pruned[1].title, "alive b");
    }

    #[test]
    fn prune_missing_recent_projects_keeps_projects_on_an_unplugged_disk() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let work = temp.path().join("work");
        std::fs::create_dir_all(work.join("alive")).expect("alive project");
        let mount = temp.path().join("mount");
        std::fs::create_dir(&mount).expect("empty mount point");
        let entry = |path: PathBuf| gwt::RecentProjectEntry {
            title: path.display().to_string(),
            path,
            kind: gwt::ProjectKind::Git,
            project_key: None,
            opened_at: None,
            off_list: false,
        };
        let kept = [
            work.join("alive"),
            temp.path().join("unplugged/project"),
            mount.join("project"),
        ];
        let mut entries: Vec<_> = kept.iter().cloned().map(entry).collect();
        entries.push(entry(work.join("deleted")));

        let pruned = super::prune_missing_recent_projects(entries, &[]);

        assert_eq!(
            pruned
                .into_iter()
                .map(|entry| entry.path)
                .collect::<Vec<_>>(),
            kept
        );
    }

    #[test]
    fn a_project_open_at_the_end_whose_folder_moved_starts_closed_and_is_explained_once() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let disk = temp.path().join("work");
        let kept = disk.join("kept");
        std::fs::create_dir_all(kept.join("develop")).expect("kept project");
        std::fs::create_dir_all(kept.join(".git")).expect("its repository");
        let moved = disk.join("moved");
        let unplugged = temp.path().join("disk/shop");
        let entry = |path: &PathBuf| gwt::RecentProjectEntry {
            path: path.clone(),
            title: "Project".to_string(),
            kind: gwt::ProjectKind::Git,
            project_key: None,
            opened_at: None,
            off_list: false,
        };
        let tab = |id: &str, root: PathBuf| gwt::PersistedSessionTabState {
            id: id.to_string(),
            title: "Project".to_string(),
            project_root: root,
            kind: gwt::ProjectKind::Git,
            migration_pending: false,
        };
        let recent = [entry(&kept), entry(&moved), entry(&unplugged)];

        let (open, gone) = super::set_aside_projects_without_folder(
            vec![
                tab("kept", kept.join("develop")),
                // One of its worktrees went; the project did not.
                tab("worktree", kept.join("work/issue-1")),
                tab("moved", moved.join("develop")),
                tab("unplugged", unplugged.join("develop")),
                tab("unknown", disk.join("never-listed")),
            ],
            &recent,
        );

        let ids: Vec<_> = open.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(ids, ["kept", "worktree", "unplugged", "unknown"]);
        assert_eq!(gone, std::slice::from_ref(&moved));
        let listed = super::prune_missing_recent_projects(recent.to_vec(), &gone);
        assert!(listed.iter().any(|entry| entry.path == moved));
        // The next start no longer finds it open, so the list drops it.
        let later = super::prune_missing_recent_projects(listed, &[]);
        assert!(!later.iter().any(|entry| entry.path == moved));
    }

    #[test]
    fn a_folder_that_was_left_without_its_repository_is_found() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let bare = |place: &std::path::Path| {
            std::fs::create_dir_all(place.join("objects")).unwrap();
            std::fs::create_dir_all(place.join("refs")).unwrap();
            std::fs::write(place.join("HEAD"), "ref: refs/heads/main\n").unwrap();
            std::fs::write(place.join("config"), "").unwrap();
        };
        let project = temp.path().join("shop");
        let worktree = project.join("work/one");
        bare(&project.join("shop.git"));
        std::fs::create_dir_all(project.join("shop.git/worktrees/one")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!(
                "gitdir: {}\n",
                project.join("shop.git/worktrees/one").display()
            ),
        )
        .unwrap();
        let itself = temp.path().join("itself");
        bare(&itself);
        for holds in [&project, &worktree, &worktree.join("src"), &itself] {
            std::fs::create_dir_all(holds).unwrap();
            assert!(!super::repository_left(holds), "{}", holds.display());
        }

        // A person moves the repository out. Something of gwt's stays behind.
        std::fs::create_dir_all(temp.path().join("new")).unwrap();
        std::fs::rename(project.join("shop.git"), temp.path().join("new/shop.git")).unwrap();
        std::fs::create_dir_all(project.join(".gwt")).unwrap();
        assert!(super::repository_left(&project));
        assert!(super::repository_left(&worktree));
        assert!(!super::repository_left(&temp.path().join("not-there")));

        let entry = gwt::RecentProjectEntry {
            path: project.clone(),
            title: "shop".to_string(),
            kind: gwt::ProjectKind::Git,
            project_key: None,
            opened_at: None,
            off_list: false,
        };
        let tab = |root: &std::path::Path, kind| gwt::PersistedSessionTabState {
            id: "shop".to_string(),
            title: "shop".to_string(),
            project_root: root.to_path_buf(),
            kind,
            migration_pending: false,
        };
        for root in [&project, &worktree] {
            let (open, gone) = super::set_aside_projects_without_folder(
                vec![tab(root, gwt::ProjectKind::Git)],
                std::slice::from_ref(&entry),
            );
            assert!(open.is_empty(), "it is not opened as an empty project");
            assert_eq!(gone, std::slice::from_ref(&project));
        }
        let folder = tab(&project, gwt::ProjectKind::NonRepo);
        let (open, _) =
            super::set_aside_projects_without_folder(vec![folder], std::slice::from_ref(&entry));
        assert_eq!(open.len(), 1, "a folder never under Git misses nothing");
    }

    #[test]
    fn a_folder_that_did_not_open_is_told_apart_from_a_disk_that_is_away() {
        use gwt::ProjectFolderState as State;
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let here = temp.path().join("here");
        std::fs::create_dir_all(&here).expect("folder");
        std::fs::write(temp.path().join("a-file"), "text").expect("file");

        let state = super::project_folder_state;
        assert_eq!(state(&here), State::Failed);
        assert_eq!(state(&temp.path().join("renamed")), State::Gone);
        assert_eq!(state(&temp.path().join("a-file")), State::Gone);
        assert_eq!(state(&temp.path().join("disk/shop")), State::Unreachable);
    }

    #[test]
    fn prune_missing_recent_projects_returns_input_when_all_paths_exist() {
        let entries = vec![gwt::RecentProjectEntry {
            path: PathBuf::from("/tmp/here"),
            title: "alive".to_string(),
            kind: gwt::ProjectKind::Git,
            project_key: None,
            opened_at: None,
            off_list: false,
        }];
        let pruned = super::prune_missing_recent_projects_with(entries.clone(), |_| true);
        assert_eq!(pruned.len(), 1);
        assert_eq!(pruned[0].path, entries[0].path);
    }

    #[test]
    fn parse_git_remote_v_dedupes_fetch_and_push_lines() {
        let stdout = "\
origin\thttps://github.com/akiojin/gwt (fetch)
origin\thttps://github.com/akiojin/gwt (push)
upstream\tgit@github.com:anthropics/example.git (fetch)
upstream\tgit@github.com:anthropics/example.git (push)
";
        let parsed = super::parse_git_remote_v(stdout);
        assert_eq!(
            parsed,
            vec![
                (s("origin"), s("https://github.com/akiojin/gwt")),
                (s("upstream"), s("git@github.com:anthropics/example.git")),
            ]
        );
    }

    fn seed_git_identity(path: &std::path::Path) {
        for (key, value) in [
            ("user.email", "tests@example.com"),
            ("user.name", "Test User"),
        ] {
            gwt_core::process::hidden_command("git")
                .args(["config", key, value])
                .current_dir(path)
                .output()
                .expect("git config");
        }
    }

    fn run_git(repo: &std::path::Path, args: &[&str]) {
        let status = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git command should run");
        assert!(
            status.success(),
            "git {args:?} failed in {}",
            repo.display()
        );
    }

    /// SPEC-2014 FR-PERF-002: branch_worktree_path must locate the worktree
    /// path for a non-HEAD branch by consulting the WorktreeManager list
    /// alone, without first spawning `git branch --show-current`.
    #[test]
    fn branch_worktree_path_resolves_linked_worktree_for_target_branch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo dir");
        run_git(&repo, &["init", "--initial-branch=main"]);
        seed_git_identity(&repo);
        run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);
        run_git(&repo, &["branch", "feature/alpha"]);
        let alpha_path = tmp.path().join("alpha");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                alpha_path.to_str().unwrap(),
                "feature/alpha",
            ],
        );

        let resolved = super::branch_worktree_path(&repo, "feature/alpha")
            .expect("branch worktree path must resolve");
        assert!(
            super::same_worktree_path(&resolved, &alpha_path),
            "expected {} to resolve to {}",
            resolved.display(),
            alpha_path.display(),
        );
    }

    #[test]
    fn branch_worktree_path_returns_none_for_unknown_branch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo dir");
        run_git(&repo, &["init", "--initial-branch=main"]);
        seed_git_identity(&repo);
        run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);

        assert!(super::branch_worktree_path(&repo, "feature/never-exists").is_none());
    }

    // -------------------------------------------------------------------
    // Issue #2867: Recent Projects worktree pollution
    // normalize_recent_project_path must collapse worktree paths under a
    // bare layout down to the workspace home so the Recent Projects list
    // does not fill up with repeated entries for the same project.
    // -------------------------------------------------------------------

    fn make_bare_workspace_with_worktrees(tmp: &std::path::Path, worktrees: &[&str]) {
        let bare = tmp.join("repo.git");
        std::fs::create_dir_all(&bare).expect("bare dir");
        run_git(&bare, &["init", "--bare"]);

        let bootstrap = tmp.join(".bootstrap");
        run_git(tmp, &["clone", bare.to_str().unwrap(), ".bootstrap"]);
        seed_git_identity(&bootstrap);
        run_git(&bootstrap, &["checkout", "-b", "develop"]);
        run_git(&bootstrap, &["commit", "--allow-empty", "-m", "init"]);
        run_git(&bootstrap, &["push", "origin", "develop"]);

        for (index, worktree) in worktrees.iter().enumerate() {
            let path = tmp.join(worktree);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("worktree parent");
            }
            // First worktree reuses `develop`; subsequent worktrees create
            // unique branches so `git worktree add` doesn't reject them.
            if index == 0 {
                run_git(
                    &bare,
                    &["worktree", "add", path.to_str().unwrap(), "develop"],
                );
            } else {
                let branch = format!("feature/wt-{index}");
                run_git(
                    &bare,
                    &[
                        "worktree",
                        "add",
                        "-b",
                        &branch,
                        path.to_str().unwrap(),
                        "develop",
                    ],
                );
            }
        }
        std::fs::remove_dir_all(&bootstrap).expect("remove bootstrap");
    }

    #[test]
    fn normalize_recent_project_path_returns_workspace_home_for_bare_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        make_bare_workspace_with_worktrees(tmp.path(), &["develop"]);
        let worktree = tmp.path().join("develop");

        let normalized = super::normalize_recent_project_path(&worktree);

        let expected = std::fs::canonicalize(tmp.path()).expect("canonical workspace home");
        assert_eq!(
            std::fs::canonicalize(&normalized).expect("canonical normalized"),
            expected,
            "worktree path must normalize to workspace home (Issue #2867)"
        );
    }

    #[test]
    fn normalize_recent_project_path_keeps_workspace_home_for_bare_layout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        make_bare_workspace_with_worktrees(tmp.path(), &["develop"]);

        let normalized = super::normalize_recent_project_path(tmp.path());

        let expected = std::fs::canonicalize(tmp.path()).expect("canonical");
        assert_eq!(
            std::fs::canonicalize(&normalized).expect("canonical normalized"),
            expected,
            "workspace home itself must stay as workspace home"
        );
    }

    #[test]
    fn normalize_recent_project_path_returns_repo_root_for_normal_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        run_git(&repo, &["init"]);
        seed_git_identity(&repo);
        run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);

        let normalized = super::normalize_recent_project_path(&repo);

        assert_eq!(
            std::fs::canonicalize(&normalized).expect("canonical normalized"),
            std::fs::canonicalize(&repo).expect("canonical repo"),
            "normal repo root must normalize to itself"
        );
    }

    #[test]
    fn normalize_recent_project_path_returns_input_for_non_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).expect("plain dir");

        let normalized = super::normalize_recent_project_path(&plain);

        assert_eq!(
            normalized, plain,
            "non-repo path must be returned unchanged"
        );
    }

    #[test]
    fn normalize_recent_projects_collapses_worktrees_into_single_workspace_home() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        make_bare_workspace_with_worktrees(tmp.path(), &["develop", "work/20260518"]);

        let entries = vec![
            gwt::RecentProjectEntry {
                path: tmp.path().to_path_buf(),
                title: "workspace".to_string(),
                kind: gwt::ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
            gwt::RecentProjectEntry {
                path: tmp.path().join("develop"),
                title: "develop".to_string(),
                kind: gwt::ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
            gwt::RecentProjectEntry {
                path: tmp.path().join("work/20260518"),
                title: "20260518".to_string(),
                kind: gwt::ProjectKind::Git,
                project_key: None,
                opened_at: None,
                off_list: false,
            },
        ];

        let normalized = super::dedupe_recent_projects(super::normalize_recent_projects(entries));

        assert_eq!(
            normalized.len(),
            1,
            "all three entries must collapse to the single workspace home"
        );
        let expected = std::fs::canonicalize(tmp.path()).expect("canonical workspace home");
        assert_eq!(
            std::fs::canonicalize(&normalized[0].path).expect("canonical normalized entry"),
            expected,
            "remaining entry must be the workspace home, not a worktree"
        );
    }

    #[test]
    fn branch_worktree_path_resolves_head_branch_via_main_worktree_listing() {
        // SPEC-2014 FR-PERF-002 regression: when the requested branch is the
        // HEAD of the main worktree, branch_worktree_path must still return
        // that worktree's path. Earlier revisions short-circuited this case
        // through `git branch --show-current`; the WorktreeManager list now
        // owns the resolution alone.
        let tmp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo dir");
        run_git(&repo, &["init", "--initial-branch=main"]);
        seed_git_identity(&repo);
        run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);

        let resolved =
            super::branch_worktree_path(&repo, "main").expect("HEAD branch must resolve");
        assert!(
            super::same_worktree_path(&resolved, &repo),
            "expected {} to resolve to {}",
            resolved.display(),
            repo.display(),
        );
    }
}
