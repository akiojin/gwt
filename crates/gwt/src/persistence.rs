use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
};

use gwt_agent::AgentColor;
use serde::{Deserialize, Serialize};

use crate::preset::WindowPreset;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKanbanLane {
    Plan,
    Active,
    Blocked,
    Done,
}

impl AgentKanbanLane {
    pub const ALL: [Self; 4] = [Self::Plan, Self::Active, Self::Blocked, Self::Done];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WindowPlacement {
    #[default]
    #[serde(alias = "canvas")]
    Surface,
    AgentKanban {
        board_id: String,
        lane_id: AgentKanbanLane,
        order: u32,
        collapsed: bool,
    },
    /// The window stays observable through pane operations and is mirrored
    /// read-only in its owning Issue preview without selecting its terminal.
    IssuePreview {
        issue_window_id: String,
        issue_number: u64,
    },
}

impl WindowPlacement {
    pub fn is_surface(&self) -> bool {
        matches!(self, Self::Surface)
    }

    /// Whether an Issue preview or Kanban surface owns this window's content.
    pub fn is_contained(&self) -> bool {
        matches!(self, Self::AgentKanban { .. } | Self::IssuePreview { .. })
    }

    pub fn issue_preview_issue_number(&self) -> Option<u64> {
        match self {
            Self::IssuePreview { issue_number, .. } => Some(*issue_number),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowState {
    #[serde(alias = "ready")]
    Running,
    // US-69: renamed from `NotStarted`. Serializes to "starting"; legacy
    // `not_started` spellings remain accepted for backward compatibility.
    #[serde(
        alias = "not_started",
        alias = "not-started",
        alias = "notStarted",
        alias = "NotStarted"
    )]
    Starting,
    Idle,
    Waiting,
    #[serde(alias = "exited")]
    Stopped,
    Error,
    Interrupted,
}

pub type WindowProcessStatus = WindowState;

impl WindowState {
    #[allow(non_upper_case_globals)]
    pub const Ready: Self = Self::Running;
    #[allow(non_upper_case_globals)]
    pub const Exited: Self = Self::Stopped;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WindowWorktreeForm {
    #[serde(rename = "intake")]
    Ephemeral,
    #[serde(rename = "execution")]
    BranchBacked,
    #[default]
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowSurfaceOwner {
    Pm,
    Agents,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedWindowState {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_title_detail: Option<String>,
    pub preset: WindowPreset,
    /// Origin of an auxiliary surface; this never grants the PM role.
    /// Missing values retain the legacy preset-based classification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_owner: Option<WindowSurfaceOwner>,
    /// Legacy wire name for the window's most recent selection order.
    pub z_index: u32,
    pub status: WindowState,
    #[serde(default, skip_serializing_if = "WindowPlacement::is_surface")]
    pub placement: WindowPlacement,
    #[serde(default = "default_persist_window")]
    pub persist: bool,
    /// Identifier of the agent occupying this window. Persisted across
    /// restarts so SPEC #2133 の色付けが復元される。`preset.Agent` の
    /// window では launch wizard 起動時に設定される。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Assigned memorable identity, independent of provider and Work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// Wire-only color hint sent to the WebView. 送信直前に backend が
    /// `agent_id` フィールド (または `preset` のフォールバック) から計算する。
    /// disk には書かない (`skip_deserializing` + skip_serializing_if で
    /// 読み書き両方向に漏らさない)。SPEC #2133 FR-008.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub agent_color: Option<AgentColor>,
    /// Worktree form for agent windows. This is computed for frontend chrome
    /// and defaults to `unknown` for restored windows where no live
    /// launch/session signal is available. The legacy wire field name remains
    /// stable for downgrade compatibility.
    #[serde(default, rename = "lane_kind")]
    pub worktree_form: WindowWorktreeForm,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// SPEC-3885 FR-011: the Issue this agent window belongs to. It is durable and
    /// independent of `placement`, so Windowize (IssuePreview -> Surface) keeps the
    /// Issue header and FR-012's return-to-list knows which row to fold back into.
    /// `None` is a session with no Issue behind it, which stays a bare terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_issue_number: Option<u64>,
    /// gwt ended this agent's process because the seat had no work. The window
    /// stays `Stopped` until Restart, without asking for the person's attention.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub released: bool,
    /// The agent waits for the end of a usage limit, or for the account that
    /// takes its work over. Kept, because gwt can end before that comes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_limit: bool,
    /// SPEC-3885 T-020: wire-only moment this window's agent runtime started,
    /// in milliseconds since the Unix epoch. The Issue row's elapsed time reads
    /// it so a frontend reload does not restart the clock from the last state
    /// change it happened to observe. Like `agent_color` it is recomputed per
    /// broadcast and never read back from disk — a stored timestamp would
    /// outlive the PTY it describes.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub runtime_started_at_ms: Option<u64>,
    /// SPEC-3431 FR-020: wire-only marker for the project's resident PM
    /// window, recomputed per broadcast from the durable PM registration. It
    /// is never deserialized from disk — a stored flag would drift from
    /// `agents.json` — matching the `agent_color` wire-only convention above.
    #[serde(default, skip_deserializing)]
    pub is_pm: bool,
    /// The current PM runtime's operation-derived title activity; never restored.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub pm_activity: Option<crate::pm_activity::PmActivity>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedWindowRegistry {
    #[serde(deserialize_with = "deserialize_restorable_windows")]
    pub windows: Vec<PersistedWindowState>,
    /// Legacy wire name for the next window selection order.
    pub next_z_index: u32,
}

/// Drop windows a newer gwt can no longer describe instead of failing the
/// whole restore. A retired preset (Issue #3164's Improvement Inbox) still
/// appears in workspaces saved while that window was open; rejecting the file
/// would wipe every other window the user had opened, so an unreadable entry
/// costs only itself.
fn deserialize_restorable_windows<'de, D>(
    deserializer: D,
) -> Result<Vec<PersistedWindowState>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|value| serde_json::from_value::<PersistedWindowState>(value).ok())
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Git,
    Bare,
    NonRepo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProjectEntry {
    pub path: PathBuf,
    pub title: String,
    pub kind: ProjectKind,
    /// The address (`/p/<key>`) this project had when its folder was last
    /// read. It names the project while the folder is not there to ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    /// When it was opened last. Absent on entries from before gwt kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<String>,
    /// A person took it off the list of closed projects. The entry stays: it
    /// is how gwt knows that the project's records are still somebody's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off_list: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedSessionTabState {
    pub id: String,
    pub title: String,
    pub project_root: PathBuf,
    pub kind: ProjectKind,
    /// The folder's layout has to change before anything starts in it. Kept,
    /// so that a restart does not start without asking (SPEC-1934 FR-057).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub migration_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedSessionState {
    #[serde(default)]
    pub tabs: Vec<PersistedSessionTabState>,
    /// Issue #4535 AC-4: read-only legacy field.
    ///
    /// Which project a viewer is looking at belongs to the browser tab that is
    /// viewing it (SPEC #3287), not to one process-wide value in the session
    /// file — a second browser tab switching projects used to move it for
    /// everyone. It is still *read*, because a legacy session file is the only
    /// thing that can say which of several duplicate project roots the user was
    /// last on (see [`collapse_duplicate_session_tabs`]), but it is never
    /// written back, so the key disappears on the first save.
    #[serde(rename = "active_tab_id", default, skip_serializing)]
    pub legacy_active_tab_id: Option<String>,
    #[serde(default)]
    pub recent_projects: Vec<RecentProjectEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct LegacyPersistedProjectTabState {
    pub id: String,
    pub title: String,
    pub project_root: PathBuf,
    pub kind: ProjectKind,
    pub workspace: PersistedWindowRegistry,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct LegacyPersistedAppState {
    #[serde(default)]
    pub tabs: Vec<LegacyPersistedProjectTabState>,
    pub active_tab_id: Option<String>,
    #[serde(default)]
    pub recent_projects: Vec<RecentProjectEntry>,
}

/// Issue #4535 AC-2: collapse legacy duplicate project roots down to one tab
/// per [`ProjectKey`](gwt_core::repo_hash::ProjectKey).
///
/// Sessions written before the project store keyed on a ProjectKey could hold
/// several tabs for one repository — the workspace home and one of its
/// worktrees, or the same root opened twice. Each of those tabs loads and then
/// *writes back* `~/.gwt/projects/<key>/workspace.json`, so the last tab to
/// persist silently overwrites its siblings' workspaces.
///
/// The survivor is deterministic: the tab named by the legacy `active_tab_id`
/// wins, because that is the workspace the user was last looking at; otherwise the
/// first tab in session order wins. Ordering of the surviving tabs is session
/// order in both cases, so a collapse never reshuffles the tab bar.
///
/// `project_key_of` is injected so the ordering contract is testable without a
/// git fixture per tab; production passes
/// [`project_scope_hash`](gwt_core::paths::project_scope_hash).
pub fn collapse_duplicate_session_tabs(
    tabs: Vec<PersistedSessionTabState>,
    active_tab_id: Option<&str>,
    project_key_of: impl Fn(&Path) -> gwt_core::repo_hash::ProjectKey,
) -> Vec<PersistedSessionTabState> {
    let keys: Vec<_> = tabs
        .iter()
        .map(|tab| project_key_of(&tab.project_root))
        .collect();
    let active_key = active_tab_id.and_then(|active| {
        tabs.iter()
            .position(|tab| tab.id == active)
            .map(|index| keys[index].clone())
    });
    let mut kept: Vec<gwt_core::repo_hash::ProjectKey> = Vec::new();
    tabs.into_iter()
        .zip(keys)
        .filter(|(tab, key)| {
            // The active tab claims its key even when a duplicate precedes it.
            if active_key.as_ref() == Some(key) && Some(tab.id.as_str()) != active_tab_id {
                return false;
            }
            if kept.contains(key) {
                return false;
            }
            kept.push(key.clone());
            true
        })
        .map(|(tab, _)| tab)
        .collect()
}

pub fn empty_workspace_state() -> PersistedWindowRegistry {
    PersistedWindowRegistry {
        windows: Vec::new(),
        next_z_index: 1,
    }
}

pub fn default_workspace_state() -> PersistedWindowRegistry {
    PersistedWindowRegistry {
        windows: vec![
            PersistedWindowState {
                id: "claude-1".to_string(),
                title: "Claude".to_string(),
                preset: WindowPreset::Claude,
                z_index: 1,
                status: WindowState::Running,
                placement: WindowPlacement::Surface,
                persist: true,
                purpose_title: None,
                dynamic_title: None,
                dynamic_title_detail: None,
                agent_id: None,
                agent_name: None,
                agent_color: None,
                worktree_form: WindowWorktreeForm::Unknown,
                session_id: None,
                linked_issue_number: None,
                runtime_started_at_ms: None,
                released: false,
                at_limit: false,
                surface_owner: None,
                is_pm: false,
                pm_activity: None,
            },
            PersistedWindowState {
                id: "codex-1".to_string(),
                title: "Codex".to_string(),
                preset: WindowPreset::Codex,
                z_index: 2,
                status: WindowState::Running,
                placement: WindowPlacement::Surface,
                persist: true,
                purpose_title: None,
                dynamic_title: None,
                dynamic_title_detail: None,
                agent_id: None,
                agent_name: None,
                agent_color: None,
                worktree_form: WindowWorktreeForm::Unknown,
                session_id: None,
                linked_issue_number: None,
                runtime_started_at_ms: None,
                released: false,
                at_limit: false,
                surface_owner: None,
                is_pm: false,
                pm_activity: None,
            },
        ],
        next_z_index: 3,
    }
}

pub fn default_session_state() -> PersistedSessionState {
    PersistedSessionState {
        tabs: Vec::new(),
        legacy_active_tab_id: None,
        recent_projects: Vec::new(),
    }
}

pub fn pause_process_windows_for_restore(state: &mut PersistedWindowRegistry) {
    for window in &mut state.windows {
        // Keep the durable failure signal: otherwise the next restore may
        // mistake a diagnostic Agent pane for an empty stopped placeholder.
        if window.preset.is_agent_terminal() && window.status == WindowState::Error {
            continue;
        }
        if window.preset.requires_process() {
            window.status = WindowState::Stopped;
        }
    }
}

/// `Interrupted` is also what a live agent shows after its turn was cut short.
/// Only its Session says that the process itself had ended by then.
fn windows_that_ended_mid_turn(
    state: &PersistedWindowRegistry,
    sessions_dir: &Path,
) -> std::collections::HashSet<String> {
    state
        .windows
        .iter()
        .filter(|window| {
            window.preset.is_agent_terminal()
                && window.status == WindowState::Interrupted
                && window.session_id.as_deref().is_some_and(|id| {
                    gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml")))
                        .is_ok_and(|session| session.ended_mid_turn())
                })
        })
        .map(|window| window.id.clone())
        .collect()
}

pub const OWNER_OPERATION_PANE_PREFIX: &str = "project-pane";

pub(crate) fn is_owner_operation_pane_id(id: &str) -> bool {
    id.strip_prefix(OWNER_OPERATION_PANE_PREFIX)
        .and_then(|suffix| suffix.strip_prefix('-'))
        .is_some_and(|digest| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// Saved windows that a load leaves out. Many readers load the file, so only a
/// restore tells about them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LeftOutWindows {
    retired: usize,
    repeated: usize,
}

fn normalize_loaded_workspace_state(state: &mut PersistedWindowRegistry) -> LeftOutWindows {
    let mut retired = 0;
    for window in &mut state.windows {
        // Saved by an earlier version.
        window
            .purpose_title
            .take_if(|title| crate::window_registry::names_no_work(title));
    }
    state.windows.retain(|window| {
        if window.preset == WindowPreset::Shell
            && window.status == WindowState::Stopped
            && window.session_id.is_none()
            && window.agent_id.is_none()
            && is_owner_operation_pane_id(&window.id)
        {
            // Older owners retained their launch-scoped Shell rows after exit.
            false
        } else if window.preset.is_removed_legacy() {
            retired += 1;
            false
        } else {
            true
        }
    });
    for window in &mut state.windows {
        let canonical = window.preset.canonical_surface_preset();
        if window.preset != canonical {
            // Keep the window identity: IssuePreview placements reference it.
            window.preset = canonical;
            window.title = canonical.title().to_string();
        }
    }
    let next_z_index = state
        .windows
        .iter()
        .map(|window| window.z_index)
        .max()
        .unwrap_or(0)
        + 1;
    state.next_z_index = state.next_z_index.max(next_z_index);

    // Old Settings windows also hosted the Kanban. Keep the settings window
    // intact, but move its preview links to an independent Issues host.
    let settings_ids: Vec<_> = state
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Settings)
        .map(|window| window.id.clone())
        .collect();
    if state.windows.iter().any(|window| {
        matches!(&window.placement, WindowPlacement::IssuePreview { issue_window_id, .. }
            if settings_ids.contains(issue_window_id))
    }) {
        let mut registry = crate::window_registry::WindowRegistry::from_persisted(state.clone());
        let issue_host = registry.issue_preview_host_window_id().unwrap_or_else(|| {
            let host = registry.add_window(WindowPreset::Issue);
            state.next_z_index = registry.persisted().next_z_index;
            state.windows.push(host.clone());
            host.id
        });
        for window in &mut state.windows {
            if let WindowPlacement::IssuePreview {
                issue_window_id, ..
            } = &mut window.placement
            {
                if settings_ids.contains(issue_window_id) {
                    *issue_window_id = issue_host.clone();
                }
            }
        }
    }
    LeftOutWindows {
        retired,
        repeated: drop_repeated_surfaces(state),
    }
}

/// The project shows one surface at a time, so a second window of the same
/// screen is never seen, yet every page load reads it again. The one looked at
/// last stays, and what the others held moves to it.
fn drop_repeated_surfaces(state: &mut PersistedWindowRegistry) -> usize {
    let mut kept: Vec<(WindowPreset, Option<WindowSurfaceOwner>, String, u32)> = Vec::new();
    for window in &state.windows {
        if !window.preset.is_singleton_surface() {
            continue;
        }
        match kept
            .iter_mut()
            .find(|(preset, owner, ..)| *preset == window.preset && *owner == window.surface_owner)
        {
            Some((.., id, z_index)) if window.z_index > *z_index => {
                (*id, *z_index) = (window.id.clone(), window.z_index);
            }
            Some(_) => {}
            None => kept.push((
                window.preset,
                window.surface_owner,
                window.id.clone(),
                window.z_index,
            )),
        }
    }
    let moved: HashMap<String, String> = state
        .windows
        .iter()
        .filter_map(|window| {
            let (.., id, _) = kept.iter().find(|(preset, owner, ..)| {
                *preset == window.preset && *owner == window.surface_owner
            })?;
            (*id != window.id).then(|| (window.id.clone(), id.clone()))
        })
        .collect();
    if moved.is_empty() {
        return 0;
    }
    state
        .windows
        .retain(|window| !moved.contains_key(&window.id));
    for window in &mut state.windows {
        if let WindowPlacement::IssuePreview {
            issue_window_id: host,
            ..
        }
        | WindowPlacement::AgentKanban { board_id: host, .. } = &mut window.placement
        {
            if let Some(id) = moved.get(host) {
                *host = id.clone();
            }
        }
    }
    moved.len()
}

fn default_persist_window() -> bool {
    true
}

pub fn legacy_workspace_state_path() -> PathBuf {
    gwt_core::paths::gwt_home()
        .join("poc")
        .join("terminal")
        .join("workspace.json")
}

pub fn workspace_state_path(project_root: &Path) -> PathBuf {
    let repo_hash = gwt_core::paths::project_scope_hash(project_root);
    gwt_core::paths::gwt_project_dir(&repo_hash).join("workspace.json")
}

pub fn load_session_state(path: &Path) -> std::io::Result<PersistedSessionState> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(default_session_state());
        }
        Err(error) => return Err(error),
    };
    serde_json::from_str(&content).map_err(Into::into)
}

/// A recent project's place as a person writes it, beside the real one.
const HOME_PLACE: &str = "home_path";

/// The `~/…` that the file at `path` holds for each recent project. A file that
/// cannot be read holds none: this only helps to find a project again.
fn saved_home_places(path: &Path) -> HashMap<PathBuf, String> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Saved {
        recent_projects: Vec<Place>,
    }
    #[derive(Deserialize)]
    struct Place {
        path: PathBuf,
        #[serde(default)]
        home_path: Option<String>,
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|content| serde_json::from_str::<Saved>(&content).ok())
        .unwrap_or_default()
        .recent_projects
        .into_iter()
        .filter_map(|place| Some((place.path, place.home_path?)))
        .collect()
}

/// project-data-directory FR-033: a project whose folder is gone from its real
/// place, and is found under the `~/…` it was saved with, is there now. The
/// link in the person's folder leads to another disk since then. Only the same
/// repository counts, so another project that took the name is left alone.
/// Whether a project was followed.
fn follow_moved_projects(
    state: &mut PersistedSessionState,
    home_places: impl FnOnce() -> HashMap<PathBuf, String>,
) -> bool {
    let is_gone = |path: &Path| matches!(path.try_exists(), Ok(false));
    let gone: Vec<_> = state
        .recent_projects
        .iter_mut()
        .filter(|entry| is_gone(&entry.path))
        .collect();
    if gone.is_empty() {
        return false;
    }
    let home_places = home_places();
    let holds = |place: &Path, key: &str| {
        place.is_dir() && gwt_core::paths::project_scope_hash(place).as_str() == key
    };
    let mut moved = Vec::new();
    for entry in gone {
        let (Some(key), Some(shown)) = (entry.project_key.clone(), home_places.get(&entry.path))
        else {
            continue;
        };
        let place = crate::home_path::read(shown);
        if holds(&place, &key) {
            moved.push((
                std::mem::replace(&mut entry.path, place.clone()),
                place,
                key,
            ));
        }
    }
    // An open project goes with its folder. One that was open at a worktree
    // stays there only while Git still knows the worktree at its new place.
    for tab in &mut state.tabs {
        let followed = moved
            .iter()
            .filter_map(|(from, to, key)| {
                Some((tab.project_root.strip_prefix(from).ok()?, to, key))
            })
            .min_by_key(|(rest, ..)| rest.components().count());
        if let Some((rest, to, key)) = followed {
            let place = to.join(rest);
            let root = if holds(&place, key) { &place } else { to };
            // Without what `join` may leave behind an empty rest.
            tab.project_root = root.components().collect();
        }
    }
    !moved.is_empty()
}

pub fn save_session_state(path: &Path, state: &PersistedSessionState) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        gwt_core::paths::ensure_dir(parent)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
    }
    let mut saved = serde_json::to_value(state)?;
    let mut before = None;
    for (entry, item) in state.recent_projects.iter().zip(
        saved["recent_projects"]
            .as_array_mut()
            .into_iter()
            .flatten(),
    ) {
        // A link that leads elsewhere now no longer names the old place. What
        // named it before is how the project is found again.
        let shown = Some(crate::home_path::shown(&entry.path))
            .filter(|shown| shown.starts_with('~'))
            .or_else(|| {
                before
                    .get_or_insert_with(|| saved_home_places(path))
                    .get(&entry.path)
                    .cloned()
            });
        if let Some(shown) = shown {
            item[HOME_PLACE] = shown.into();
        }
    }
    atomic_write(path, serde_json::to_string_pretty(&saved)?.as_bytes())
}

/// Load the saved tabs for startup. One file that cannot be read must not keep
/// gwt from starting: it is set aside and gwt starts without saved tabs.
pub fn load_startup_session_state(path: &Path) -> std::io::Result<PersistedSessionState> {
    let mut state = load_or_set_aside(path, load_session_state, default_session_state)?;
    if follow_moved_projects(&mut state, || saved_home_places(path)) {
        // Hooks and the daemon read the file themselves. The next save writes
        // the same, so one that fails now is not lost.
        if let Err(error) = save_session_state(path, &state) {
            tracing::warn!(%error, "the new places of moved projects are not saved yet");
        }
    }
    Ok(state)
}

/// Tries for a file that could not be opened or read, 100 ms apart.
const PASSING_READ_ERROR_RETRIES: u32 = 10;

/// Load `path`, or move a file whose content cannot be read next to itself and
/// go on with `fallback`. The next save then cannot overwrite the only copy,
/// so a file that cannot be moved stays an error.
///
/// Only the content says that a file is broken. Any other error (no free
/// descriptor, a scanner holding the file) can pass, and would cost a project
/// its windows for a file that is fine, so it is tried again first.
fn load_or_set_aside<T>(
    path: &Path,
    load: impl Fn(&Path) -> std::io::Result<T>,
    fallback: impl FnOnce() -> T,
) -> std::io::Result<T> {
    use std::io::ErrorKind::{InvalidData, UnexpectedEof};

    let mut retries = PASSING_READ_ERROR_RETRIES;
    let error = loop {
        match load(path) {
            Ok(state) => return Ok(state),
            Err(error) if retries == 0 || matches!(error.kind(), InvalidData | UnexpectedEof) => {
                break error
            }
            Err(_) => retries -= 1,
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".unreadable-{}", uuid::Uuid::new_v4().simple()));
    let set_aside = path.with_file_name(name);
    std::fs::rename(path, &set_aside).map_err(|rename| {
        std::io::Error::new(
            error.kind(),
            format!(
                "{} cannot be read ({error}) and could not be set aside: {rename}",
                path.display()
            ),
        )
    })?;
    tracing::error!(
        path = %path.display(),
        set_aside = %set_aside.display(),
        %error,
        "saved state could not be read; it was set aside and gwt goes on without it"
    );
    Ok(fallback())
}

/// A seat whose every account is at its limit has no process, and goes on with
/// this very work once one has room again.
pub fn waits_at_a_limit(worktree: &Path, session_id: &str) -> bool {
    load_workspace_state(&workspace_state_path(worktree)).is_ok_and(|saved| {
        let mut rows = saved.windows.iter();
        rows.any(|row| row.at_limit && row.session_id.as_deref() == Some(session_id))
    })
}

pub fn load_workspace_state(path: &Path) -> std::io::Result<PersistedWindowRegistry> {
    read_workspace_state(path).map(|(workspace, _)| workspace)
}

fn read_workspace_state(path: &Path) -> std::io::Result<(PersistedWindowRegistry, LeftOutWindows)> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((empty_workspace_state(), LeftOutWindows::default()));
        }
        Err(error) => return Err(error),
    };
    let mut workspace: PersistedWindowRegistry = serde_json::from_str(&content)?;
    let left_out = normalize_loaded_workspace_state(&mut workspace);
    Ok((workspace, left_out))
}

/// The Sessions of all saved windows, those of a retired screen included.
///
/// This is for readers of every project store: it neither restores the windows
/// nor reports what a restore would drop.
pub fn saved_window_session_ids(path: &Path) -> std::io::Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Saved {
        windows: Vec<SavedWindow>,
    }
    #[derive(Deserialize)]
    struct SavedWindow {
        #[serde(default)]
        session_id: Option<String>,
    }
    let content = match std::fs::read(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let saved: Saved = serde_json::from_slice(&content)?;
    Ok(saved
        .windows
        .into_iter()
        .filter_map(|window| window.session_id)
        .collect())
}

pub fn load_restored_workspace_state(
    project_root: &Path,
) -> std::io::Result<PersistedWindowRegistry> {
    let (mut workspace, left_out) = load_or_set_aside(
        &workspace_state_path(project_root),
        read_workspace_state,
        || (empty_workspace_state(), LeftOutWindows::default()),
    )?;
    if left_out != LeftOutWindows::default() {
        tracing::info!(
            project_root = %project_root.display(),
            retired = left_out.retired,
            repeated = left_out.repeated,
            "restored without the windows of retired and repeated screens"
        );
    }
    let names = workspace
        .windows
        .iter()
        .filter(|window| window.preset.is_agent_terminal() && !window.is_pm)
        .filter_map(|window| window.agent_name.clone())
        .collect();
    // Reserve legacy identities before a restored window can be closed or renamed
    // by any runtime action, including actions before the first naming tick.
    // The naming tick seeds them again, so a history that cannot be written
    // now is no reason to keep the project closed.
    if let Err(error) = crate::agent_names::remember(
        &gwt_core::paths::gwt_project_dir_for_repo_path(project_root).join("agent-names.jsonl"),
        &names,
    ) {
        tracing::warn!(
            project_root = %project_root.display(),
            %error,
            "restored agent names could not be reserved"
        );
    }
    let ended_mid_turn =
        windows_that_ended_mid_turn(&workspace, &gwt_core::paths::gwt_sessions_dir());
    pause_process_windows_for_restore(&mut workspace);
    for window in &mut workspace.windows {
        if ended_mid_turn.contains(&window.id) {
            window.status = WindowState::Interrupted;
        }
    }
    Ok(workspace)
}

pub fn save_workspace_state(path: &Path, state: &PersistedWindowRegistry) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        gwt_core::paths::ensure_dir(parent)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
    }
    let content = serde_json::to_string_pretty(state)?;
    atomic_write(path, content.as_bytes())
}

/// Persist a workspace snapshot with a crash-durable acceptance boundary.
/// Unlike [`save_workspace_state`], scratch-file and parent-directory sync
/// failures are returned so callers cannot ACK a durable launch delivery
/// before the exact window is recoverable after restart.
pub fn save_workspace_state_durable(
    path: &Path,
    state: &PersistedWindowRegistry,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        gwt_core::paths::ensure_dir(parent)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
    }
    let content = serde_json::to_string_pretty(state)?;
    write_durable_bytes(path, content.as_bytes())
}

pub(crate) fn write_durable_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    durable_atomic_write_with_parent_sync(path, bytes, sync_parent_directory)
}

fn durable_atomic_write_with_parent_sync(
    target: &Path,
    bytes: &[u8],
    sync_parent: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let parent = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "durable workspace target has no parent directory",
        )
    })?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file_mut().sync_all()?;
    tmp.persist(target).map_err(|error| error.error)?;
    sync_parent(target)
}

#[cfg(unix)]
fn sync_parent_directory(path: &Path) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent_directory(_path: &Path) -> std::io::Result<()> {
    // std::fs::File cannot open directory handles portably on Windows. The
    // scratch file itself is still sync_all'd before the atomic replacement.
    Ok(())
}

/// Write `bytes` to `target` via a sibling temp file + rename so callers never
/// observe a partial file. Used by [`save_session_state`] /
/// [`save_workspace_state`] so the async persist worker (Issue #2694 Phase B)
/// cannot leave torn state visible to load_*_state readers.
///
/// `sync_all()` failures are surfaced through `tracing::warn!` instead of
/// being returned. Atomicity (no torn reads) is preserved by the rename
/// regardless, but durability across a crash/power-loss becomes best-effort
/// when fsync fails — operators need a visible diagnostic for that case.
fn atomic_write(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "atomic_write target has no parent directory",
        )
    })?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    if let Err(err) = tmp.as_file_mut().sync_all() {
        tracing::warn!(
            target = %target.display(),
            error = %err,
            "atomic_write sync_all failed; rename will still produce an atomic update but durability across crash is best-effort",
        );
    }
    tmp.persist(target).map_err(|err| err.error)?;
    Ok(())
}

pub fn migrate_legacy_workspace_state(
    legacy_path: &Path,
    session_path: &Path,
    fallback_project_root: &Path,
    fallback_kind: ProjectKind,
) -> std::io::Result<()> {
    if session_path.exists() || !legacy_path.exists() {
        return Ok(());
    }

    let content = std::fs::read_to_string(legacy_path)?;
    let value: serde_json::Value = serde_json::from_str(&content)?;
    let (session_state, workspaces) = if value.get("tabs").is_some() {
        let legacy: LegacyPersistedAppState = serde_json::from_value(value)?;
        (
            PersistedSessionState {
                tabs: legacy
                    .tabs
                    .iter()
                    .map(|tab| PersistedSessionTabState {
                        id: tab.id.clone(),
                        title: tab.title.clone(),
                        project_root: tab.project_root.clone(),
                        kind: tab.kind,
                        migration_pending: false,
                    })
                    .collect(),
                legacy_active_tab_id: legacy.active_tab_id,
                recent_projects: legacy.recent_projects,
            },
            legacy
                .tabs
                .into_iter()
                .map(|tab| (tab.project_root, tab.workspace))
                .collect::<Vec<_>>(),
        )
    } else {
        let workspace: PersistedWindowRegistry = serde_json::from_value(value)?;
        let title = project_title_from_path(fallback_project_root);
        (
            PersistedSessionState {
                tabs: vec![PersistedSessionTabState {
                    id: "project-1".to_string(),
                    title: title.clone(),
                    project_root: fallback_project_root.to_path_buf(),
                    kind: fallback_kind,
                    migration_pending: false,
                }],
                legacy_active_tab_id: Some("project-1".to_string()),
                recent_projects: vec![RecentProjectEntry {
                    path: fallback_project_root.to_path_buf(),
                    title,
                    kind: fallback_kind,
                    project_key: None,
                    opened_at: None,
                    off_list: false,
                }],
            },
            vec![(fallback_project_root.to_path_buf(), workspace)],
        )
    };

    for (project_root, mut workspace) in workspaces {
        let path = workspace_state_path(&project_root);
        if path.exists() {
            continue;
        }
        normalize_loaded_workspace_state(&mut workspace);
        save_workspace_state(&path, &workspace)?;
    }

    // The old file stays, so an older gwt still finds the state it knows
    // (SPEC project-data-directory FR-027). It is not read again: a saved
    // session state ends this migration above.
    save_session_state(session_path, &session_state)
}

/// What a project is called from one of its worktrees: `notes` for
/// `notes/develop` beside `notes/notes.git`, and the folder's own name for a
/// plain clone. It looks at a few names and starts no git.
pub fn project_title_from_worktree(path: &Path) -> String {
    let home = path.ancestors().skip(1).take(3).find(|folder| {
        folder.file_name().is_some_and(|name| {
            let mut bare = name.to_os_string();
            bare.push(".git");
            let bare = folder.join(bare);
            bare.join("HEAD").is_file() && bare.join("objects").is_dir()
        })
    });
    project_title_from_path(home.unwrap_or(path))
}

pub fn project_title_from_path(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::ScopedGwtHome;
    use tempfile::tempdir;

    use super::*;

    fn scoped_home(path: &std::path::Path) -> ScopedGwtHome {
        ScopedGwtHome::set(path)
    }

    #[test]
    fn a_worktree_is_called_like_its_project() {
        let temp = tempdir().unwrap();
        let home = temp.path().join("notes");
        std::fs::create_dir_all(home.join("notes.git/objects")).unwrap();
        std::fs::write(home.join("notes.git/HEAD"), "ref: refs/heads/main").unwrap();
        let title = |path: &str| project_title_from_worktree(&temp.path().join(path));
        assert_eq!(title("notes/develop"), "notes");
        assert_eq!(title("notes/work/issue-2"), "notes");
        assert_eq!(title("clone"), "clone");
    }

    #[test]
    fn empty_workspace_contains_no_windows() {
        let state = empty_workspace_state();
        assert!(state.windows.is_empty());
        assert_eq!(state.next_z_index, 1);
    }

    #[test]
    fn workspace_load_discards_stopped_operation_shells_only() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let mut registry = crate::WindowRegistry::from_persisted(empty_workspace_state());
        let ordinary = registry.add_window(WindowPreset::Shell);
        let mut stopped = ordinary.clone();
        stopped.id = format!("project-pane-{}", "a".repeat(64));
        stopped.status = WindowState::Stopped;
        let mut running = stopped.clone();
        running.id = format!("project-pane-{}", "b".repeat(64));
        running.status = WindowState::Running;
        let mut agent = stopped.clone();
        agent.id = format!("project-pane-{}", "c".repeat(64));
        agent.preset = WindowPreset::Agent;
        agent.session_id = Some("resumable-session".into());
        registry.set_status(&ordinary.id, WindowState::Stopped);
        let mut workspace = registry.persistable_state();
        workspace
            .windows
            .extend([stopped, running.clone(), agent.clone()]);
        save_workspace_state(&path, &workspace).unwrap();

        let restored = load_workspace_state(&path).unwrap();
        assert_eq!(
            restored
                .windows
                .iter()
                .map(|window| window.id.as_str())
                .collect::<Vec<_>>(),
            [ordinary.id.as_str(), running.id.as_str(), agent.id.as_str()]
        );
    }

    #[test]
    fn surface_owner_survives_workspace_save_and_restore() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        let mut value = serde_json::to_value(default_workspace_state()).expect("workspace");
        value["windows"][0]["surface_owner"] = serde_json::json!("pm");
        value["windows"][0]["is_pm"] = serde_json::json!(true);
        value["windows"][1]["surface_owner"] = serde_json::json!("agents");
        let state: PersistedWindowRegistry = serde_json::from_value(value).expect("owners");
        save_workspace_state(&path, &state).expect("save");
        let mut loaded = load_workspace_state(&path).expect("restore");
        pause_process_windows_for_restore(&mut loaded);
        let restored = serde_json::to_value(&loaded).expect("readback");
        assert_eq!(restored["windows"][0]["surface_owner"], "pm");
        assert_eq!(restored["windows"][1]["surface_owner"], "agents");
        assert!(
            !loaded.windows[0].is_pm,
            "ownership must not confer the PM role"
        );
        let legacy = serde_json::to_value(default_workspace_state()).expect("legacy");
        assert!(legacy["windows"][0].get("surface_owner").is_none());
    }

    #[test]
    fn default_workspace_contains_claude_and_codex_windows() {
        let state = default_workspace_state();
        let titles: Vec<&str> = state
            .windows
            .iter()
            .map(|window| window.title.as_str())
            .collect();
        assert_eq!(titles, vec!["Claude", "Codex"]);
        assert_eq!(state.next_z_index, 3);
    }

    /// Issue #4535 AC-2 helpers: map a project root onto a stand-in ProjectKey
    /// so the collapse ordering is exercised without one git fixture per tab.
    fn session_tab(id: &str, project_root: &str) -> PersistedSessionTabState {
        PersistedSessionTabState {
            id: id.to_string(),
            title: id.to_string(),
            project_root: PathBuf::from(project_root),
            kind: ProjectKind::Git,
            migration_pending: false,
        }
    }

    /// Every root that shares a leading path component resolves to one key,
    /// mirroring a workspace home and its worktrees resolving to one origin.
    fn stub_project_key(path: &std::path::Path) -> gwt_core::repo_hash::ProjectKey {
        // `/tmp/ws/<project>/...` -> the `/tmp/ws/<project>` workspace home.
        let workspace_home: PathBuf = path.components().take(4).collect();
        gwt_core::repo_hash::compute_path_hash(&workspace_home)
    }

    fn collapsed_ids(
        tabs: Vec<PersistedSessionTabState>,
        active_tab_id: Option<&str>,
    ) -> Vec<String> {
        collapse_duplicate_session_tabs(tabs, active_tab_id, stub_project_key)
            .into_iter()
            .map(|tab| tab.id)
            .collect()
    }

    #[test]
    fn collapse_duplicate_session_tabs_keeps_the_active_entry_of_a_duplicated_root() {
        let tabs = vec![
            session_tab("project-1", "/tmp/ws/gwt/develop"),
            session_tab("project-2", "/tmp/ws/gwt/work/issue-1"),
            session_tab("project-3", "/tmp/ws/other/develop"),
        ];

        assert_eq!(
            collapsed_ids(tabs, Some("project-2")),
            vec!["project-2", "project-3"],
            "the active tab must survive its duplicate group, even when a duplicate precedes it"
        );
    }

    #[test]
    fn collapse_duplicate_session_tabs_falls_back_to_session_order() {
        let tabs = vec![
            session_tab("project-1", "/tmp/ws/gwt/develop"),
            session_tab("project-2", "/tmp/ws/gwt/work/issue-1"),
            session_tab("project-3", "/tmp/ws/other/develop"),
        ];

        // No active id, and an active id naming a tab that no longer exists,
        // both fall back to the first tab in session order.
        assert_eq!(
            collapsed_ids(tabs.clone(), None),
            vec!["project-1", "project-3"]
        );
        assert_eq!(
            collapsed_ids(tabs, Some("project-gone")),
            vec!["project-1", "project-3"]
        );
    }

    #[test]
    fn collapse_duplicate_session_tabs_preserves_every_unique_project() {
        let tabs = vec![
            session_tab("project-1", "/tmp/ws/gwt/develop"),
            session_tab("project-2", "/tmp/ws/other/develop"),
            session_tab("project-3", "/tmp/ws/third/develop"),
        ];

        assert_eq!(
            collapsed_ids(tabs, Some("project-2")),
            vec!["project-1", "project-2", "project-3"],
            "collapsing duplicates must not drop or reorder unique projects"
        );
    }

    #[test]
    fn load_session_state_defaults_to_empty_state_for_missing_file() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("session.json");

        let loaded = load_session_state(&path).expect("load");
        assert_eq!(loaded, default_session_state());
    }

    /// project-data-directory FR-033: `~/Workspace` leads to another disk since
    /// gwt was closed, and the projects went there with it.
    #[test]
    fn a_project_is_followed_to_where_its_place_in_the_home_folder_leads_now() {
        use std::fs;

        use gwt_core::test_support::link_folder;

        let temp = tempdir().unwrap();
        let place = dunce::canonicalize(temp.path()).unwrap();
        let home = place.join("home");
        fs::create_dir_all(&home).unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(&home);
        let git = |folder: &Path, args: &[&str]| {
            let git = gwt_core::process::hidden_command("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(folder)
                .output()
                .unwrap();
            assert!(git.status.success(), "{git:?}");
        };
        let repository = |folder: &Path, name: &str| {
            fs::create_dir_all(folder).unwrap();
            git(folder, &["init", "-q"]);
            let origin = format!("https://github.com/example/{name}.git");
            git(folder, &["remote", "add", "origin", &origin]);
        };
        let (old, new) = (place.join("old/Workspace"), place.join("new/Workspace"));
        for name in ["shop", "blog"] {
            repository(&old.join(name), name);
        }
        // The layout gwt makes: a bare repository, and worktrees beside it.
        // `docs` was open at its worktree.
        let docs = old.join("docs");
        repository(&docs.join("docs.git"), "docs");
        git(
            &docs.join("docs.git"),
            &["commit", "-q", "--allow-empty", "-m", "x"],
        );
        git(
            &docs.join("docs.git"),
            &["worktree", "add", "-q", "../main-tree"],
        );
        fs::rename(docs.join("docs.git/.git"), docs.join("bare")).unwrap();
        fs::remove_dir_all(docs.join("docs.git")).unwrap();
        fs::rename(docs.join("bare"), docs.join("docs.git")).unwrap();
        git(&docs.join("docs.git"), &["config", "core.bare", "true"]);
        git(
            &docs.join("docs.git"),
            &["worktree", "repair", "../main-tree"],
        );

        let link = home.join("Workspace");
        link_folder(&old, &link);
        let entry = |name: &str| RecentProjectEntry {
            path: old.join(name),
            title: name.to_owned(),
            kind: ProjectKind::Git,
            project_key: Some(gwt_core::paths::project_scope_hash(&old.join(name)).to_string()),
            opened_at: None,
            off_list: false,
        };
        let tab = |root: PathBuf| PersistedSessionTabState {
            id: root.display().to_string(),
            title: "a project".to_owned(),
            project_root: root,
            kind: ProjectKind::Git,
            migration_pending: false,
        };
        let state = PersistedSessionState {
            tabs: vec![tab(old.join("shop")), tab(docs.join("main-tree"))],
            legacy_active_tab_id: None,
            recent_projects: vec![entry("shop"), entry("blog"), entry("docs")],
        };
        let path = place.join("session.json");
        save_session_state(&path, &state).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("\"~/Workspace/shop\""), "{written}");
        assert_eq!(load_startup_session_state(&path).unwrap(), state);

        // Two moved along; another project took the name of the third.
        fs::create_dir_all(&new).unwrap();
        for name in ["shop", "docs"] {
            fs::rename(old.join(name), new.join(name)).unwrap();
        }
        fs::remove_dir_all(old.join("blog")).unwrap();
        repository(&new.join("blog"), "another-blog");
        #[cfg(windows)]
        fs::remove_dir(&link).unwrap();
        #[cfg(not(windows))]
        fs::remove_file(&link).unwrap();
        // gwt was still open, and saved once more while no link named the old
        // place: the names it had then have to stay.
        let named = saved_home_places(&path);
        crate::home_path::forget_names();
        save_session_state(&path, &state).unwrap();
        assert_eq!(saved_home_places(&path), named);
        link_folder(&new, &link);
        crate::home_path::forget_names();

        assert_eq!(
            load_session_state(&path).unwrap(),
            state,
            "only a start looks"
        );
        let found = load_startup_session_state(&path).unwrap();
        let recent: Vec<_> = found
            .recent_projects
            .iter()
            .map(|entry| &entry.path)
            .collect();
        assert_eq!(
            recent,
            [&new.join("shop"), &old.join("blog"), &new.join("docs")]
        );
        let open: Vec<_> = found.tabs.iter().map(|tab| &tab.project_root).collect();
        assert_eq!(
            open,
            [&new.join("shop"), &new.join("docs")],
            "Git lost the worktree, so its project opens"
        );
        assert_eq!(load_session_state(&path).unwrap(), found, "and it is saved");
    }

    #[test]
    fn save_and_load_session_state_round_trip() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("session.json");
        let project_root = dir.path().join("demo");
        let state = PersistedSessionState {
            legacy_active_tab_id: None,
            recent_projects: vec![
                RecentProjectEntry {
                    path: project_root.clone(),
                    title: "demo".to_string(),
                    kind: ProjectKind::Git,
                    project_key: None,
                    opened_at: None,
                    off_list: false,
                },
                RecentProjectEntry {
                    path: dir.path().join("notes"),
                    title: "notes".to_string(),
                    kind: ProjectKind::NonRepo,
                    project_key: None,
                    opened_at: None,
                    off_list: false,
                },
            ],
            tabs: vec![
                PersistedSessionTabState {
                    id: "project-1".to_string(),
                    title: "demo".to_string(),
                    project_root,
                    kind: ProjectKind::Git,
                    migration_pending: false,
                },
                PersistedSessionTabState {
                    id: "project-2".to_string(),
                    title: "notes".to_string(),
                    project_root: dir.path().join("notes"),
                    kind: ProjectKind::NonRepo,
                    migration_pending: false,
                },
            ],
        };

        save_session_state(&path, &state).expect("save should succeed");
        let loaded = load_session_state(&path).expect("load");
        assert_eq!(loaded, state);
    }

    /// Issue #4535 AC-4: which project a viewer is looking at belongs to the
    /// browser tab viewing it (SPEC #3287), so the process-wide `active_tab_id`
    /// is read for legacy files and then dropped on the first save.
    #[test]
    fn saving_a_legacy_session_drops_active_tab_id_but_still_reads_it() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("session.json");
        std::fs::write(
            &path,
            r#"{
  "tabs": [
    {
      "id": "project-1",
      "title": "demo",
      "project_root": "/tmp/demo",
      "kind": "git"
    },
    {
      "id": "project-2",
      "title": "notes",
      "project_root": "/tmp/notes",
      "kind": "non_repo"
    }
  ],
  "active_tab_id": "project-2",
  "recent_projects": []
}"#,
        )
        .expect("seed legacy session");

        let loaded = load_session_state(&path).expect("legacy load");
        assert_eq!(
            loaded.legacy_active_tab_id.as_deref(),
            Some("project-2"),
            "read compatibility: a legacy file still reports its active tab"
        );

        save_session_state(&path, &loaded).expect("save");

        let raw = std::fs::read_to_string(&path).expect("read saved session");
        assert!(
            !raw.contains("active_tab_id"),
            "the saved session must not carry active_tab_id: {raw}"
        );
        let reloaded = load_session_state(&path).expect("reload");
        assert_eq!(reloaded.legacy_active_tab_id, None);
        assert_eq!(
            reloaded.tabs.len(),
            2,
            "dropping the legacy field must not disturb the tabs themselves"
        );
    }

    #[test]
    fn load_workspace_state_defaults_to_empty_state_for_missing_file() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");

        let loaded = load_workspace_state(&path).expect("load");
        assert_eq!(loaded, empty_workspace_state());
    }

    #[test]
    fn save_and_load_workspace_state_round_trip() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        let state = PersistedWindowRegistry {
            windows: vec![
                PersistedWindowState {
                    id: "shell-1".to_string(),
                    title: "Shell".to_string(),
                    preset: WindowPreset::Shell,
                    z_index: 4,
                    status: WindowProcessStatus::Running,
                    placement: WindowPlacement::Surface,
                    persist: true,
                    purpose_title: None,
                    dynamic_title: None,
                    dynamic_title_detail: None,
                    agent_id: None,
                    agent_name: None,
                    agent_color: None,
                    worktree_form: WindowWorktreeForm::Unknown,
                    session_id: None,
                    linked_issue_number: None,
                    runtime_started_at_ms: None,
                    released: false,
                    at_limit: false,
                    surface_owner: None,
                    is_pm: false,
                    pm_activity: None,
                },
                PersistedWindowState {
                    id: "settings-1".to_string(),
                    title: "Settings".to_string(),
                    preset: WindowPreset::Settings,
                    z_index: 5,
                    status: WindowState::Running,
                    placement: WindowPlacement::Surface,
                    persist: true,
                    purpose_title: None,
                    dynamic_title: None,
                    dynamic_title_detail: None,
                    agent_id: None,
                    agent_name: None,
                    agent_color: None,
                    worktree_form: WindowWorktreeForm::Unknown,
                    session_id: None,
                    linked_issue_number: None,
                    runtime_started_at_ms: None,
                    released: false,
                    at_limit: false,
                    surface_owner: None,
                    is_pm: false,
                    pm_activity: None,
                },
            ],
            next_z_index: 6,
        };

        save_workspace_state(&path, &state).expect("save should succeed");
        let loaded = load_workspace_state(&path).expect("load");
        assert_eq!(loaded, state);
    }

    #[test]
    fn durable_workspace_write_surfaces_post_rename_parent_sync_failure() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        let state = default_workspace_state();
        let content = serde_json::to_string_pretty(&state).expect("serialize workspace");

        let error = durable_atomic_write_with_parent_sync(&path, content.as_bytes(), |_| {
            Err(std::io::Error::other("injected parent sync failure"))
        })
        .expect_err("post-rename durability failure must remain visible");

        assert!(error.to_string().contains("injected parent sync failure"));
        assert_eq!(
            load_workspace_state(&path).expect("rename completed before sync failure"),
            state
        );
    }

    #[test]
    fn load_workspace_state_accepts_legacy_workspace_payload_without_new_fields() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "shell-1",
      "title": "Shell",
      "preset": "shell",
      "geometry": { "x": 20.0, "y": 40.0, "width": 640.0, "height": 420.0 },
      "z_index": 1,
      "status": "ready",
      "persist": true
    }
  ],
  "next_z_index": 2
}"#,
        )
        .expect("legacy workspace write");

        let loaded = load_workspace_state(&path).expect("legacy load");
        assert_eq!(loaded.next_z_index, 2);
        // SPEC #2133: legacy window payloads predate agent_id / agent_color.
        // serde `default` は無い値を None に初期化する。
        assert!(loaded.windows[0].agent_id.is_none());
        assert!(loaded.windows[0].agent_color.is_none());
        assert_eq!(loaded.windows[0].placement, WindowPlacement::Surface);
    }

    #[test]
    fn load_workspace_state_maps_legacy_lane_wire_to_worktree_form() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "agent-intake",
      "title": "Ephemeral Agent",
      "preset": "agent",
      "geometry": { "x": 0.0, "y": 0.0, "width": 640.0, "height": 420.0 },
      "z_index": 1,
      "status": "running",
      "persist": true,
      "lane_kind": "intake"
    },
    {
      "id": "agent-execution",
      "title": "Branch-backed Agent",
      "preset": "agent",
      "geometry": { "x": 20.0, "y": 20.0, "width": 640.0, "height": 420.0 },
      "z_index": 2,
      "status": "running",
      "persist": true,
      "lane_kind": "execution"
    },
    {
      "id": "agent-unknown",
      "title": "Restored Agent",
      "preset": "agent",
      "geometry": { "x": 40.0, "y": 40.0, "width": 640.0, "height": 420.0 },
      "z_index": 3,
      "status": "stopped",
      "persist": true,
      "lane_kind": "unknown"
    }
  ],
  "next_z_index": 4
}"#,
        )
        .expect("legacy workspace write");

        let loaded = load_workspace_state(&path).expect("legacy lane wire load");
        assert_eq!(
            loaded
                .windows
                .iter()
                .map(|window| window.worktree_form)
                .collect::<Vec<_>>(),
            vec![
                WindowWorktreeForm::Ephemeral,
                WindowWorktreeForm::BranchBacked,
                WindowWorktreeForm::Unknown,
            ]
        );

        let serialized = serde_json::to_value(&loaded).expect("reserialize workspace");
        let windows = serialized["windows"]
            .as_array()
            .expect("serialized windows");
        assert_eq!(
            windows
                .iter()
                .map(|window| window["lane_kind"].as_str().expect("legacy lane value"))
                .collect::<Vec<_>>(),
            vec!["intake", "execution", "unknown"]
        );
        assert!(
            windows
                .iter()
                .all(|window| window.get("worktree_form").is_none()),
            "canonical Rust field name must not leak into the legacy wire format"
        );
    }

    // Legacy layout fields are ignored on restore and disappear on the first
    // save, while process identity and semantic ownership remain intact.
    #[test]
    fn load_workspace_state_ignores_legacy_layout_fields_and_preserves_identity() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "viewport": { "x": -9000.0, "y": 4500.0, "zoom": 0.2 },
  "windows": [
    {
      "id": "shell-1",
      "title": "Shell",
      "preset": "shell",
      "geometry": { "x": 20.0, "y": 40.0, "width": 640.0, "height": 420.0 },
      "z_index": 1,
      "status": "ready",
      "persist": true,
      "session_id": "session-legacy",
      "linked_issue_number": 4777,
      "surface_owner": "agents",
      "placement": { "kind": "canvas" },
      "geometry_revision": 12,
      "tab_group_id": "legacy-group",
      "tab_group_active": false,
      "minimized": true,
      "maximized": true,
      "pre_maximize_geometry": { "x": 1.0, "y": 2.0, "width": 800.0, "height": 600.0 }
    }
  ],
  "next_z_index": 2
}"#,
        )
        .expect("legacy workspace write");

        let loaded =
            load_workspace_state(&path).expect("legacy maximize/minimize keys must be ignored");
        assert_eq!(loaded.windows.len(), 1);
        assert_eq!(loaded.windows[0].id, "shell-1");
        assert_eq!(loaded.windows[0].placement, WindowPlacement::Surface);
        assert_eq!(loaded.next_z_index, 2);
        assert_eq!(
            loaded.windows[0].session_id.as_deref(),
            Some("session-legacy")
        );
        assert_eq!(loaded.windows[0].linked_issue_number, Some(4777));
        assert_eq!(
            loaded.windows[0].surface_owner,
            Some(WindowSurfaceOwner::Agents)
        );
        save_workspace_state(&path, &loaded).expect("save migrated workspace");
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("saved workspace bytes"))
                .expect("saved workspace JSON");
        assert!(
            saved.get("viewport").is_none(),
            "legacy viewport must not be saved"
        );
        for field in [
            "geometry",
            "geometry_revision",
            "tab_group_id",
            "tab_group_active",
            "minimized",
            "maximized",
            "pre_maximize_geometry",
        ] {
            assert!(
                saved["windows"][0].get(field).is_none(),
                "legacy {field} must not be saved"
            );
        }
        assert_eq!(
            load_workspace_state(&path).expect("reload migrated workspace"),
            loaded
        );
    }

    // SPEC-3671 T-005: adding a third `WindowPlacement` variant must not change how
    // already-persisted workspaces read. Untagged windows stay `Canvas` and existing
    // `agent_kanban` blobs keep their lane data.
    #[test]
    fn load_workspace_state_reads_placements_written_before_issue_preview() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "shell-1",
      "title": "Shell",
      "preset": "shell",
      "geometry": { "x": 20.0, "y": 40.0, "width": 640.0, "height": 420.0 },
      "z_index": 1,
      "status": "ready",
      "persist": true
    },
    {
      "id": "agent-1",
      "title": "Agent",
      "preset": "agent",
      "geometry": { "x": 60.0, "y": 80.0, "width": 720.0, "height": 420.0 },
      "z_index": 2,
      "status": "ready",
      "persist": true,
      "placement": {
        "kind": "agent_kanban",
        "board_id": "agent-kanban-1",
        "lane_id": "active",
        "order": 2,
        "collapsed": false
      }
    }
  ],
  "next_z_index": 3
}"#,
        )
        .expect("legacy workspace write");

        let loaded = load_workspace_state(&path).expect("pre-IssuePreview placements must load");
        assert_eq!(loaded.windows.len(), 2);
        assert_eq!(loaded.windows[0].placement, WindowPlacement::Surface);
        assert_eq!(
            loaded.windows[1].placement,
            WindowPlacement::AgentKanban {
                board_id: "agent-kanban-1".to_string(),
                lane_id: AgentKanbanLane::Active,
                order: 2,
                collapsed: false,
            }
        );
    }

    // SPEC-3671 FR-001 / T-006.
    #[test]
    fn persisted_window_state_round_trips_issue_preview_placement() {
        let mut window = default_workspace_state().windows.remove(0);
        window.preset = WindowPreset::Agent;
        window.placement = WindowPlacement::IssuePreview {
            issue_window_id: "issue-1".to_string(),
            issue_number: 3671,
        };

        let json = serde_json::to_string(&window).expect("serialize");
        assert!(
            json.contains("\"issue_preview\""),
            "placement kind must be explicit: {json}"
        );

        let parsed: PersistedWindowState = serde_json::from_str(&json).expect("parse");
        assert_eq!(
            parsed.placement,
            WindowPlacement::IssuePreview {
                issue_window_id: "issue-1".to_string(),
                issue_number: 3671,
            }
        );
        assert!(!parsed.placement.is_surface());
        assert!(parsed.placement.is_contained());
        assert_eq!(parsed.placement.issue_preview_issue_number(), Some(3671));
    }

    // SPEC-3671 T-014: a restored `issue_preview` window must not silently degrade to
    // `Canvas`; that regression is exactly the "12 windows opened at once" incident the
    // SPEC was filed for.
    #[test]
    fn load_workspace_state_restores_issue_preview_without_canvas_fallback() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "agent-1",
      "title": "Agent",
      "preset": "agent",
      "geometry": { "x": 60.0, "y": 80.0, "width": 720.0, "height": 420.0 },
      "z_index": 1,
      "status": "error",
      "persist": true,
      "placement": {
        "kind": "issue_preview",
        "issue_window_id": "issue-1",
        "issue_number": 3671
      }
    }
  ],
  "next_z_index": 2
}"#,
        )
        .expect("issue preview workspace write");

        let loaded = load_workspace_state(&path).expect("issue_preview placement must load");
        assert_eq!(loaded.windows.len(), 1);
        assert_eq!(
            loaded.windows[0].placement,
            WindowPlacement::IssuePreview {
                issue_window_id: "issue-1".to_string(),
                issue_number: 3671,
            }
        );
    }

    #[test]
    fn load_workspace_state_migrates_issue_hosts_preserving_preview_links() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        let template = default_workspace_state().windows.remove(0);
        let mut state = empty_workspace_state();
        for preset in [
            WindowPreset::Settings,
            WindowPreset::Issue,
            WindowPreset::Scheduler,
            WindowPreset::Spec,
            WindowPreset::Work,
            WindowPreset::Branches,
        ] {
            let mut host = template.clone();
            host.id = preset.id_prefix().to_string();
            host.title = preset.title().to_string();
            host.preset = preset;
            state.windows.push(host);
        }
        let mut agent = template.clone();
        agent.id = "agent-1".to_string();
        agent.preset = WindowPreset::Agent;
        agent.placement = WindowPlacement::IssuePreview {
            issue_window_id: "issue".to_string(),
            issue_number: 5321,
        };
        state.windows.push(agent);
        let mut settings_preview = template;
        settings_preview.id = "agent-2".to_string();
        settings_preview.preset = WindowPreset::Agent;
        settings_preview.placement = WindowPlacement::IssuePreview {
            issue_window_id: "settings".to_string(),
            issue_number: 4777,
        };
        state.windows.push(settings_preview);
        save_workspace_state(&path, &state).expect("save legacy workspace");

        let loaded = load_workspace_state(&path).expect("restore legacy workspace");
        // The project shows one Issues screen: the legacy hosts become one.
        let ids: Vec<_> = loaded.windows.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["settings", "issue", "agent-1", "agent-2"]);
        assert_eq!(loaded.windows[0].preset, WindowPreset::Settings);
        assert_eq!(loaded.windows[1].preset, WindowPreset::Issue);
        assert_eq!(loaded.windows[1].title, WindowPreset::Issue.title());
        for (index, issue_number) in [(2, 5321), (3, 4777)] {
            assert_eq!(
                loaded.windows[index].placement,
                WindowPlacement::IssuePreview {
                    issue_window_id: "issue".to_string(),
                    issue_number,
                }
            );
        }
        save_workspace_state(&path, &loaded).expect("save migrated workspace");
        assert_eq!(load_workspace_state(&path).expect("reload"), loaded);
    }

    /// Opening a link used to add one more hidden window each time.
    #[test]
    fn load_workspace_state_keeps_one_window_of_each_screen() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        let template = default_workspace_state().windows.remove(0);
        let mut state = empty_workspace_state();
        let mut add = |id: &str, preset, z_index, surface_owner| {
            let mut window = template.clone();
            (window.id, window.preset, window.z_index) = (id.to_string(), preset, z_index);
            window.surface_owner = surface_owner;
            state.windows.push(window);
        };
        add("issue-1", WindowPreset::Issue, 1, None);
        add("issue-2", WindowPreset::Issue, 5, None);
        add("logs-1", WindowPreset::Logs, 4, None);
        add("logs-2", WindowPreset::Logs, 2, None);
        add("settings-1", WindowPreset::Settings, 3, None);
        add(
            "settings-2",
            WindowPreset::Settings,
            6,
            Some(WindowSurfaceOwner::Pm),
        );
        add("shell-1", WindowPreset::Shell, 7, None);
        add("shell-2", WindowPreset::Shell, 8, None);
        add("agent-1", WindowPreset::Agent, 9, None);
        add("agent-2", WindowPreset::Agent, 10, None);
        state.windows[8].placement = WindowPlacement::IssuePreview {
            issue_window_id: "issue-1".to_string(),
            issue_number: 12,
        };
        save_workspace_state(&path, &state).expect("save");

        let loaded = load_workspace_state(&path).expect("load");
        let ids: Vec<_> = loaded.windows.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "issue-2",
                "logs-1",
                "settings-1",
                "settings-2",
                "shell-1",
                "shell-2",
                "agent-1",
                "agent-2"
            ]
        );
        assert_eq!(
            loaded.windows[6].placement,
            WindowPlacement::IssuePreview {
                issue_window_id: "issue-2".to_string(),
                issue_number: 12,
            },
            "a preview goes with the screen that stays"
        );
    }

    #[test]
    fn load_workspace_state_moves_settings_previews_to_a_new_issue_host() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        let mut state = empty_workspace_state();
        let mut settings = default_workspace_state().windows.remove(0);
        // The previous migration retained Issue IDs while changing their preset.
        settings.id = "issue-1".to_string();
        settings.title = "A custom settings title".to_string();
        settings.preset = WindowPreset::Settings;
        let mut agent = settings.clone();
        agent.id = "agent-1".to_string();
        agent.preset = WindowPreset::Agent;
        agent.placement = WindowPlacement::IssuePreview {
            issue_window_id: settings.id.clone(),
            issue_number: 4777,
        };
        state.windows = vec![settings.clone(), agent];
        save_workspace_state(&path, &state).expect("save");

        let loaded = load_workspace_state(&path).expect("load");
        assert_eq!(loaded.windows.len(), 3);
        assert_eq!(loaded.windows[0], settings);
        assert_eq!(loaded.windows[2].preset, WindowPreset::Issue);
        assert_ne!(loaded.windows[2].id, settings.id);
        assert_eq!(
            loaded.windows[1].placement,
            WindowPlacement::IssuePreview {
                issue_window_id: loaded.windows[2].id.clone(),
                issue_number: 4777,
            }
        );
        save_workspace_state(&path, &loaded).expect("save migrated workspace");
        assert_eq!(load_workspace_state(&path).expect("reload"), loaded);
    }

    #[test]
    fn persisted_window_state_round_trips_agent_kanban_placement() {
        let mut window = default_workspace_state().windows.remove(0);
        window.preset = WindowPreset::Agent;
        window.placement = WindowPlacement::AgentKanban {
            board_id: "agent-kanban-1".to_string(),
            lane_id: AgentKanbanLane::Active,
            order: 3,
            collapsed: true,
        };

        let json = serde_json::to_string(&window).expect("serialize");
        assert!(
            json.contains("\"placement\""),
            "placement must be serialized for Kanban-contained agents: {json}"
        );
        assert!(
            json.contains("\"agent_kanban\""),
            "placement kind must be explicit: {json}"
        );

        let parsed: PersistedWindowState = serde_json::from_str(&json).expect("parse");
        assert_eq!(
            parsed.placement,
            WindowPlacement::AgentKanban {
                board_id: "agent-kanban-1".to_string(),
                lane_id: AgentKanbanLane::Active,
                order: 3,
                collapsed: true,
            }
        );
    }

    #[test]
    fn load_workspace_state_drops_retired_surfaces_and_preserves_other_windows() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        let presets = ["board", "file_tree", "console", "pr", "logs", "shell"];
        let windows: Vec<_> = presets
            .iter()
            .enumerate()
            .map(|(index, preset)| {
                serde_json::json!({
                    "id": preset,
                    "title": preset,
                    "preset": preset,
                    "geometry": { "x": 10.0, "y": 20.0, "width": 560.0, "height": 420.0 },
                    "z_index": index + 1,
                    "status": "running",
                    "persist": true,
                    "tab_group_id": if *preset == "shell" || *preset == "console" { "shell-group" } else { "board-group" },
                    "tab_group_active": *preset == "file_tree" || *preset == "console"
                })
            })
            .collect();
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({ "windows": windows, "next_z_index": 7 }))
                .expect("serialize workspace"),
        )
        .expect("write legacy workspace");

        let loaded = load_workspace_state(&path).expect("retired surfaces must not fail restore");
        assert_eq!(
            loaded
                .windows
                .iter()
                .map(|window| window.id.as_str())
                .collect::<Vec<_>>(),
            ["logs", "shell"]
        );
        assert_eq!(loaded.next_z_index, 7);
    }

    #[test]
    fn load_workspace_state_drops_legacy_memo_windows_without_failing_restore() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "memo-1",
      "title": "Memo",
      "preset": "memo",
      "geometry": { "x": 10.0, "y": 20.0, "width": 560.0, "height": 420.0 },
      "z_index": 1,
      "status": "running",
      "persist": true
    },
    {
      "id": "logs-1",
      "title": "Logs",
      "preset": "logs",
      "geometry": { "x": 40.0, "y": 60.0, "width": 520.0, "height": 480.0 },
      "z_index": 2,
      "status": "running",
      "persist": true
    }
  ],
  "next_z_index": 3
}"#,
        )
        .expect("legacy memo workspace write");

        let loaded = load_workspace_state(&path).expect("legacy memo load should not fail");
        assert_eq!(loaded.windows.len(), 1);
        assert_eq!(loaded.windows[0].id, "logs-1");
        assert_eq!(loaded.windows[0].preset, WindowPreset::Logs);
        assert_eq!(loaded.next_z_index, 3);
    }

    // The Board screen went on 2026-12-25; what it showed is read in the Logs.
    #[test]
    fn load_workspace_state_drops_board_windows() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "board-1",
      "title": "Board",
      "preset": "board",
      "geometry": { "x": 40.0, "y": 60.0, "width": 520.0, "height": 480.0 },
      "z_index": 1,
      "status": "running",
      "persist": true
    }
  ],
  "next_z_index": 2
}"#,
        )
        .expect("workspace write");

        let loaded = load_workspace_state(&path).expect("a saved Board must not fail the restore");
        assert!(loaded.windows.is_empty());
    }

    // Issue #3164: the Improvement Inbox preset was retired outright rather
    // than kept as a legacy `WindowPreset` variant. A workspace saved while
    // that window was open still names it, so an unknown preset must drop
    // just its own window instead of failing the whole restore and wiping the
    // user's layout.
    #[test]
    fn load_workspace_state_drops_windows_with_an_unknown_preset() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "improvement-1",
      "title": "Improvement Inbox",
      "preset": "improvement",
      "geometry": { "x": 10.0, "y": 20.0, "width": 560.0, "height": 420.0 },
      "z_index": 1,
      "status": "running",
      "persist": true
    },
    {
      "id": "logs-1",
      "title": "Logs",
      "preset": "logs",
      "geometry": { "x": 40.0, "y": 60.0, "width": 520.0, "height": 480.0 },
      "z_index": 2,
      "status": "running",
      "persist": true
    }
  ],
  "next_z_index": 3
}"#,
        )
        .expect("retired preset workspace write");

        let loaded = load_workspace_state(&path).expect("unknown preset must not fail the restore");
        assert_eq!(loaded.windows.len(), 1);
        assert_eq!(loaded.windows[0].id, "logs-1");
        assert_eq!(loaded.windows[0].preset, WindowPreset::Logs);
        assert_eq!(loaded.next_z_index, 3);
    }

    #[test]
    fn persisted_window_state_round_trips_session_id() {
        let mut window = default_workspace_state().windows.remove(0);
        window.session_id = Some("sess-abc-123".to_string());

        let json = serde_json::to_string(&window).expect("serialize");
        assert!(
            json.contains("\"session_id\""),
            "session_id must persist for auto-resume deduplication"
        );

        let parsed: PersistedWindowState = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed.session_id.as_deref(), Some("sess-abc-123"));
    }

    #[test]
    fn persisted_window_state_omits_session_id_when_none() {
        let window = default_workspace_state().windows.remove(0);
        assert!(window.session_id.is_none());

        let json = serde_json::to_string(&window).expect("serialize");
        assert!(
            !json.contains("session_id"),
            "session_id must be omitted when None to keep legacy payloads clean"
        );
    }

    #[test]
    fn persisted_window_state_defaults_missing_session_id() {
        let json = r#"{
  "id": "agent-1",
  "title": "Agent",
  "preset": "agent",
  "geometry": { "x": 0.0, "y": 0.0, "width": 720.0, "height": 420.0 },
  "z_index": 1,
  "status": "running",
  "persist": true
}"#;
        let parsed: PersistedWindowState = serde_json::from_str(json).expect("parse legacy");
        assert!(
            parsed.session_id.is_none(),
            "legacy payloads without session_id must default to None"
        );
    }

    #[test]
    fn pause_process_windows_for_restore_pauses_agent_windows() {
        let mut state = PersistedWindowRegistry {
            windows: vec![PersistedWindowState {
                id: "agent-1".to_string(),
                title: "Agent".to_string(),
                preset: WindowPreset::Agent,
                z_index: 1,
                status: WindowProcessStatus::Running,
                placement: WindowPlacement::Surface,
                persist: true,
                purpose_title: None,
                dynamic_title: None,
                dynamic_title_detail: None,
                agent_id: Some("claude".into()),
                agent_name: None,
                agent_color: None,
                worktree_form: WindowWorktreeForm::Unknown,
                session_id: Some("sess-1".into()),
                linked_issue_number: None,
                runtime_started_at_ms: None,
                released: false,
                at_limit: false,
                surface_owner: None,
                is_pm: false,
                pm_activity: None,
            }],
            next_z_index: 2,
        };

        pause_process_windows_for_restore(&mut state);
        assert_eq!(
            state.windows[0].status,
            WindowState::Stopped,
            "Agent windows must be paused on restore"
        );
        state.windows[0].status = WindowState::Error;
        for _ in 0..2 {
            pause_process_windows_for_restore(&mut state);
            assert_eq!(
                state.windows[0].status,
                WindowState::Error,
                "a diagnostic window must not become an empty stopped placeholder"
            );
        }
    }

    /// AC-016 of SPEC core/agent-interruption-lifecycle: a live agent whose turn
    /// was cut short shows the same state, and comes back paused as before.
    #[test]
    fn only_an_agent_that_ended_mid_turn_stays_interrupted_after_a_restart() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).expect("project");
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut state = default_workspace_state();
        let template = state.windows.remove(0);
        state.windows.clear();
        for (id, ended) in [("ended", true), ("live", false)] {
            let mut session =
                gwt_agent::Session::new(&project, "work", gwt_agent::AgentId::ClaudeCode);
            session.status = gwt_agent::AgentStatus::Interrupted;
            session.restore_window_on_startup = !ended;
            session.last_exit_code = ended.then_some(0);
            session.save(&sessions).expect("session");
            let mut window = template.clone();
            window.id = id.into();
            window.preset = WindowPreset::Agent;
            window.status = WindowState::Interrupted;
            window.persist = true;
            window.session_id = Some(session.id);
            state.windows.push(window);
        }
        save_workspace_state(&workspace_state_path(&project), &state).expect("save");
        let restored = load_restored_workspace_state(&project).expect("restore");
        let status = |id: &str| {
            restored
                .windows
                .iter()
                .find(|window| window.id == id)
                .map(|window| window.status)
        };
        assert_eq!(status("ended"), Some(WindowState::Interrupted));
        assert_eq!(status("live"), Some(WindowState::Stopped));
    }

    #[test]
    fn persisted_window_state_accepts_new_agent_id_field() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("workspace.json");
        std::fs::write(
            &path,
            r#"{
  "windows": [
    {
      "id": "claude-1",
      "title": "Claude",
      "preset": "claude",
      "geometry": { "x": 0.0, "y": 0.0, "width": 640.0, "height": 420.0 },
      "z_index": 1,
      "status": "ready",
      "persist": true,
      "agent_id": "claude"
    }
  ],
  "next_z_index": 2
}"#,
        )
        .expect("write new-format workspace");

        let loaded = load_workspace_state(&path).expect("load");
        assert_eq!(loaded.windows[0].agent_id.as_deref(), Some("claude"));
        // agent_color は wire 専用なので disk 読み込みでは常に None
        assert!(loaded.windows[0].agent_color.is_none());
    }

    #[test]
    fn persisted_window_state_serializes_agent_color_without_persisting() {
        // wire serialize では agent_color を含むが、deserialize は無視する。
        // disk 読み書きの round-trip では agent_color 情報が落ちることを確認。
        let original = PersistedWindowState {
            id: "w-1".into(),
            title: "Claude".into(),
            preset: WindowPreset::Claude,
            z_index: 1,
            status: WindowProcessStatus::Running,
            placement: WindowPlacement::Surface,
            persist: true,
            purpose_title: Some("Review launch flow".into()),
            dynamic_title: None,
            dynamic_title_detail: None,
            agent_id: Some("claude".into()),
            agent_name: None,
            agent_color: Some(AgentColor::Yellow),
            worktree_form: WindowWorktreeForm::Unknown,
            session_id: None,
            linked_issue_number: None,
            runtime_started_at_ms: None,
            released: false,
            at_limit: false,
            surface_owner: None,
            is_pm: false,
            pm_activity: None,
        };
        let json = serde_json::to_string(&original).expect("serialize");
        assert!(
            json.contains("\"agent_id\":\"claude\""),
            "agent_id should be serialized: {json}"
        );
        assert!(
            json.contains("\"agent_color\":\"yellow\""),
            "agent_color should be serialized as snake_case: {json}"
        );
        assert!(
            json.contains("\"purpose_title\":\"Review launch flow\""),
            "purpose_title should be serialized when present: {json}"
        );

        let parsed: PersistedWindowState = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed.agent_id.as_deref(), Some("claude"));
        assert_eq!(parsed.purpose_title.as_deref(), Some("Review launch flow"));
        assert_eq!(parsed.dynamic_title, None);
        assert!(
            parsed.agent_color.is_none(),
            "agent_color must be wire-only: skip_deserializing drops it"
        );
    }

    #[test]
    fn workspace_state_path_uses_project_scoped_storage() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempdir().expect("tempdir");
        let _home = scoped_home(dir.path());
        let path = workspace_state_path(dir.path());
        let hash = gwt_core::paths::project_scope_hash(dir.path());
        assert!(path.ends_with(format!("projects/{}/workspace.json", hash.as_str())));
    }

    #[test]
    fn restored_legacy_agent_names_are_reserved_before_the_first_runtime_tick() {
        let home = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project_root = tempdir().unwrap();
        let mut workspace = default_workspace_state();
        let window = &mut workspace.windows[0];
        window.preset = WindowPreset::Agent;
        window.agent_name = Some("Alice".into());
        let path = workspace_state_path(project_root.path());
        save_workspace_state(&path, &workspace).unwrap();

        let _restored = load_restored_workspace_state(project_root.path()).unwrap();
        // Closing before the first tick may remove the only legacy name snapshot.
        save_workspace_state(&path, &empty_workspace_state()).unwrap();
        let history = gwt_core::paths::gwt_project_dir_for_repo_path(project_root.path())
            .join("agent-names.jsonl");
        assert_eq!(std::fs::read_to_string(history).unwrap(), "\"Alice\"\n");
    }

    /// One broken file must cost that project its windows, not every project
    /// its start, and its content must stay on disk.
    #[test]
    fn unreadable_saved_state_is_set_aside_and_the_rest_is_restored() {
        let home = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let set_aside = |path: &Path| -> Vec<String> {
            std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|entry| {
                    let name = entry.file_name().unwrap().to_string_lossy();
                    name.starts_with(&format!(
                        "{}.unreadable-",
                        path.file_name().unwrap().to_string_lossy()
                    ))
                })
                .map(|entry| std::fs::read_to_string(entry).unwrap())
                .collect()
        };
        let (broken, healthy) = (tempdir().unwrap(), tempdir().unwrap());
        save_workspace_state(
            &workspace_state_path(healthy.path()),
            &default_workspace_state(),
        )
        .unwrap();
        let broken_path = workspace_state_path(broken.path());
        std::fs::create_dir_all(broken_path.parent().unwrap()).unwrap();
        std::fs::write(&broken_path, "{\"windows\": [").unwrap();

        let restored = load_restored_workspace_state(broken.path()).unwrap();
        assert!(restored.windows.is_empty());
        assert!(!broken_path.exists());
        assert_eq!(set_aside(&broken_path), ["{\"windows\": ["]);
        assert_eq!(
            load_restored_workspace_state(healthy.path())
                .unwrap()
                .windows
                .len(),
            default_workspace_state().windows.len()
        );

        let session_path = home.path().join("session.json");
        std::fs::write(&session_path, "not json").unwrap();
        let session = load_startup_session_state(&session_path).unwrap();
        assert!(session.tabs.is_empty());
        assert_eq!(set_aside(&session_path), ["not json"]);
    }

    #[test]
    fn a_passing_read_error_does_not_cost_the_saved_state() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        std::fs::write(&path, "saved").unwrap();
        let tries = std::cell::Cell::new(0);
        let loaded = load_or_set_aside(
            &path,
            |path| {
                tries.set(tries.get() + 1);
                if tries.get() < 3 {
                    return Err(std::io::Error::other("too many open files"));
                }
                std::fs::read_to_string(path)
            },
            String::new,
        )
        .unwrap();
        assert_eq!(loaded, "saved");
        assert!(path.exists(), "a file that is fine stays where it is");
    }

    #[test]
    fn load_restored_workspace_state_pauses_process_windows() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempdir().expect("tempdir");
        let _home = scoped_home(dir.path());
        let project_root = dir.path().join("project");
        std::fs::create_dir_all(&project_root).expect("project dir");
        let state = PersistedWindowRegistry {
            windows: vec![
                PersistedWindowState {
                    id: "shell-1".to_string(),
                    title: "Shell".to_string(),
                    preset: WindowPreset::Shell,
                    z_index: 1,
                    status: WindowProcessStatus::Running,
                    placement: WindowPlacement::Surface,
                    persist: true,
                    purpose_title: None,
                    dynamic_title: None,
                    dynamic_title_detail: None,
                    agent_id: None,
                    agent_name: None,
                    agent_color: None,
                    worktree_form: WindowWorktreeForm::Unknown,
                    session_id: None,
                    linked_issue_number: None,
                    runtime_started_at_ms: None,
                    released: false,
                    at_limit: false,
                    surface_owner: None,
                    is_pm: false,
                    pm_activity: None,
                },
                PersistedWindowState {
                    id: "board-1".to_string(),
                    title: "Files".to_string(),
                    preset: WindowPreset::Logs,
                    z_index: 2,
                    status: WindowState::Running,
                    placement: WindowPlacement::Surface,
                    persist: true,
                    purpose_title: None,
                    dynamic_title: None,
                    dynamic_title_detail: None,
                    agent_id: None,
                    agent_name: None,
                    agent_color: None,
                    worktree_form: WindowWorktreeForm::Unknown,
                    session_id: None,
                    linked_issue_number: None,
                    runtime_started_at_ms: None,
                    released: false,
                    at_limit: false,
                    surface_owner: None,
                    is_pm: false,
                    pm_activity: None,
                },
            ],
            next_z_index: 3,
        };
        save_workspace_state(&workspace_state_path(&project_root), &state).expect("save");

        let restored = load_restored_workspace_state(&project_root).expect("restore");
        assert_eq!(restored.windows[0].status, WindowState::Stopped);
        assert_eq!(restored.windows[1].status, WindowState::Running);
    }

    #[test]
    fn migrate_legacy_app_state_splits_session_and_project_workspaces() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempdir().expect("tempdir");
        let _home = scoped_home(dir.path());
        let legacy_path = dir.path().join("legacy-workspace.json");
        let session_path = dir.path().join("session.json");
        let project_one = dir.path().join("project-one");
        let project_two = dir.path().join("project-two");
        let project_one_json =
            serde_json::to_string(&project_one.display().to_string()).expect("project one json");
        let project_two_json =
            serde_json::to_string(&project_two.display().to_string()).expect("project two json");
        std::fs::create_dir_all(&project_one).expect("project one dir");
        std::fs::create_dir_all(&project_two).expect("project two dir");
        std::fs::write(
            &legacy_path,
            format!(
                r#"{{
  "tabs": [
    {{
      "id": "project-1",
      "title": "project-one",
      "project_root": {},
      "kind": "git",
      "workspace": {{
        "viewport": {{ "x": 12.0, "y": -8.0, "zoom": 1.1 }},
        "windows": [],
        "next_z_index": 3
      }}
    }},
    {{
      "id": "project-2",
      "title": "project-two",
      "project_root": {},
      "kind": "non_repo",
      "workspace": {{
        "viewport": {{ "x": 0.0, "y": 0.0, "zoom": 1.0 }},
        "windows": [],
        "next_z_index": 5
      }}
    }}
  ],
  "active_tab_id": "project-2",
  "recent_projects": [
    {{ "path": {}, "title": "project-two", "kind": "non_repo" }}
  ]
}}"#,
                project_one_json, project_two_json, project_two_json
            ),
        )
        .expect("legacy workspace write");

        migrate_legacy_workspace_state(&legacy_path, &session_path, &project_one, ProjectKind::Git)
            .expect("migrate");

        let session = load_session_state(&session_path).expect("session");
        assert_eq!(session.tabs.len(), 2);
        // Issue #4535 AC-4: the migration writes the new session file, and the
        // new file never carries `active_tab_id`.
        assert_eq!(session.legacy_active_tab_id, None);
        assert_eq!(session.recent_projects.len(), 1);

        let workspace_one = load_workspace_state(&workspace_state_path(&project_one)).expect("one");
        let workspace_two = load_workspace_state(&workspace_state_path(&project_two)).expect("two");
        assert_eq!(workspace_one.next_z_index, 3);
        assert_eq!(workspace_two.next_z_index, 5);
        assert!(legacy_path.exists(), "an older gwt can still be started");
    }

    #[test]
    fn migrate_legacy_single_workspace_uses_fallback_project_target() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempdir().expect("tempdir");
        let _home = scoped_home(dir.path());
        let legacy_path = dir.path().join("legacy-workspace.json");
        let session_path = dir.path().join("session.json");
        let project_root = dir.path().join("workspace");
        std::fs::create_dir_all(&project_root).expect("project dir");
        std::fs::write(
            &legacy_path,
            r#"{
  "windows": [],
  "next_z_index": 2
}"#,
        )
        .expect("legacy workspace write");

        migrate_legacy_workspace_state(
            &legacy_path,
            &session_path,
            &project_root,
            ProjectKind::NonRepo,
        )
        .expect("migrate");

        let session = load_session_state(&session_path).expect("session");
        assert_eq!(session.tabs.len(), 1);
        assert_eq!(session.tabs[0].project_root, project_root);
        assert_eq!(session.tabs[0].kind, ProjectKind::NonRepo);
        assert_eq!(session.tabs[0].title, "workspace");
        let workspace =
            load_workspace_state(&workspace_state_path(&project_root)).expect("workspace");
        assert_eq!(workspace.next_z_index, 2);
        assert!(legacy_path.exists(), "an older gwt can still be started");
    }

    #[test]
    fn migrate_legacy_workspace_state_keeps_existing_new_workspace() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempdir().expect("tempdir");
        let _home = scoped_home(dir.path());
        let legacy_path = dir.path().join("legacy-workspace.json");
        let session_path = dir.path().join("session.json");
        let project_root = dir.path().join("project");
        let project_root_json =
            serde_json::to_string(&project_root.display().to_string()).expect("project root json");
        std::fs::create_dir_all(&project_root).expect("project dir");
        std::fs::write(
            &legacy_path,
            format!(
                r#"{{
  "tabs": [
    {{
      "id": "project-1",
      "title": "project",
      "project_root": {},
      "kind": "git",
      "workspace": {{
        "viewport": {{ "x": 99.0, "y": 0.0, "zoom": 1.0 }},
        "windows": [],
        "next_z_index": 7
      }}
    }}
  ],
  "active_tab_id": "project-1",
  "recent_projects": []
}}"#,
                project_root_json
            ),
        )
        .expect("legacy workspace write");

        let existing = PersistedWindowRegistry {
            windows: Vec::new(),
            next_z_index: 3,
        };
        save_workspace_state(&workspace_state_path(&project_root), &existing).expect("existing");

        migrate_legacy_workspace_state(
            &legacy_path,
            &session_path,
            &project_root,
            ProjectKind::Git,
        )
        .expect("migrate");

        let workspace =
            load_workspace_state(&workspace_state_path(&project_root)).expect("workspace");
        assert_eq!(workspace, existing);
        assert!(legacy_path.exists(), "an older gwt can still be started");
    }

    #[test]
    fn pause_process_windows_for_restore_marks_only_process_windows_exited() {
        let mut state = PersistedWindowRegistry {
            windows: vec![
                PersistedWindowState {
                    id: "shell-1".to_string(),
                    title: "Shell".to_string(),
                    preset: WindowPreset::Shell,
                    z_index: 1,
                    status: WindowProcessStatus::Running,
                    placement: WindowPlacement::Surface,
                    persist: true,
                    purpose_title: None,
                    dynamic_title: None,
                    dynamic_title_detail: None,
                    agent_id: None,
                    agent_name: None,
                    agent_color: None,
                    worktree_form: WindowWorktreeForm::Unknown,
                    session_id: None,
                    linked_issue_number: None,
                    runtime_started_at_ms: None,
                    released: false,
                    at_limit: false,
                    surface_owner: None,
                    is_pm: false,
                    pm_activity: None,
                },
                PersistedWindowState {
                    id: "branches-1".to_string(),
                    title: "Branches".to_string(),
                    preset: WindowPreset::Branches,
                    z_index: 2,
                    status: WindowState::Running,
                    placement: WindowPlacement::Surface,
                    persist: true,
                    purpose_title: None,
                    dynamic_title: None,
                    dynamic_title_detail: None,
                    agent_id: None,
                    agent_name: None,
                    agent_color: None,
                    worktree_form: WindowWorktreeForm::Unknown,
                    session_id: None,
                    linked_issue_number: None,
                    runtime_started_at_ms: None,
                    released: false,
                    at_limit: false,
                    surface_owner: None,
                    is_pm: false,
                    pm_activity: None,
                },
            ],
            next_z_index: 3,
        };

        pause_process_windows_for_restore(&mut state);

        assert_eq!(state.windows[0].status, WindowState::Stopped);
        assert_eq!(state.windows[1].status, WindowState::Running);
    }

    #[test]
    fn window_state_round_trips_modern_variants_and_accepts_legacy_status_names() {
        let waiting = serde_json::from_str::<WindowState>(r#""waiting""#).expect("waiting");
        let not_started =
            serde_json::from_str::<WindowState>(r#""not_started""#).expect("not started");
        let idle = serde_json::from_str::<WindowState>(r#""idle""#).expect("idle");
        let running = serde_json::from_str::<WindowState>(r#""running""#).expect("running");
        let stopped = serde_json::from_str::<WindowState>(r#""stopped""#).expect("stopped");
        let error = serde_json::from_str::<WindowState>(r#""error""#).expect("error");
        let interrupted =
            serde_json::from_str::<WindowState>(r#""interrupted""#).expect("interrupted");

        assert_eq!(waiting, WindowState::Waiting);
        assert_eq!(not_started, WindowState::Starting);
        assert_eq!(
            serde_json::to_string(&not_started).expect("serialize not started"),
            r#""starting""#
        );
        assert_eq!(idle, WindowState::Idle);
        assert_eq!(
            serde_json::to_string(&idle).expect("serialize idle"),
            r#""idle""#
        );
        assert_eq!(running, WindowState::Running);
        assert_eq!(stopped, WindowState::Stopped);
        assert_eq!(error, WindowState::Error);
        assert_eq!(interrupted, WindowState::Interrupted);
        assert_eq!(
            serde_json::to_string(&interrupted).expect("serialize interrupted"),
            r#""interrupted""#
        );

        let legacy_starting =
            serde_json::from_str::<WindowState>(r#""starting""#).expect("legacy starting");
        let legacy_ready = serde_json::from_str::<WindowState>(r#""ready""#).expect("legacy ready");
        let legacy_exited =
            serde_json::from_str::<WindowState>(r#""exited""#).expect("legacy exited");

        // US-69: "starting" is now the canonical Starting variant (no longer Running).
        assert_eq!(legacy_starting, WindowState::Starting);
        assert_eq!(legacy_ready, WindowState::Running);
        assert_eq!(legacy_exited, WindowState::Stopped);
        assert_eq!(
            serde_json::to_string(&WindowState::Waiting).expect("serialize"),
            r#""waiting""#
        );
    }

    #[test]
    fn window_state_starting_variant_serializes_and_accepts_legacy_not_started() {
        // US-69: NotStarted renamed to Starting; canonical serialized form is "starting".
        assert_eq!(
            serde_json::to_string(&WindowState::Starting).expect("serialize starting"),
            r#""starting""#
        );
        // "starting" round-trips back to the Starting variant.
        assert_eq!(
            serde_json::from_str::<WindowState>(r#""starting""#).expect("starting"),
            WindowState::Starting
        );
        // Backward compatibility: every legacy not_started spelling deserializes to Starting.
        for legacy in [
            r#""not_started""#,
            r#""not-started""#,
            r#""notStarted""#,
            r#""NotStarted""#,
        ] {
            assert_eq!(
                serde_json::from_str::<WindowState>(legacy).expect("legacy not_started"),
                WindowState::Starting,
                "legacy {legacy} should map to Starting",
            );
        }
    }
}

#[cfg(test)]
mod agent_name_tests {
    use super::*;

    #[test]
    fn agent_name_survives_persistence_roundtrip_and_legacy_state() {
        let legacy = serde_json::to_value(default_workspace_state()).unwrap();
        let legacy_state: PersistedWindowRegistry = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(
            legacy_state.windows.len(),
            legacy["windows"].as_array().unwrap().len()
        );
        let mut named = legacy;
        named["windows"][0]["agent_name"] = "Falcon".into();
        let state: PersistedWindowRegistry = serde_json::from_value(named).unwrap();
        assert_eq!(
            serde_json::to_value(&state).unwrap()["windows"][0]["agent_name"],
            "Falcon"
        );
    }
}
