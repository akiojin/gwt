//! The Project Manager of the whole machine (common-pm-per-terminal, #8152).
//!
//! Every open project keeps its own PM. The overall PM is one more: the person
//! talks to it on Home, and it passes their words on to the PM of the project
//! they are about and sums up what comes back. It runs as the PM of a small
//! repository gwt keeps for it, so launch, restore, registration and peer
//! messages work as they do for any other PM, and closing a project never
//! touches it. That repository is no project of the person's and is left out
//! of every list.
//!
//! The switch is off until a person turns it on. While it is off nothing here
//! changes how the projects' PMs behave.

pub mod conversation;
pub mod delivery;
pub mod home;
pub mod record;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use gwt_core::{
    operation_deadline::NamedFileLock,
    project_execution_policy::{self as execution, Choice, ChoiceRequest, EffectState},
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};

use crate::{persistence::ProjectKind, pm_registry};

const SCHEMA_VERSION: u32 = 1;
/// Where the overall PM's repository is, below `~/.gwt`.
const HOME: &str = "machine-state/overall-pm/home";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverallPmState {
    pub schema_version: u32,
    pub enabled: bool,
    /// Every change adds one, so a reader can tell a stale copy.
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<String>,
    /// The project key of the overall PM's repository, once it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_key: Option<String>,
    /// Whether to say what the overall PM changes. Decided once, when it is
    /// first turned on (first-run-setup FR-023).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<bool>,
}

impl Default for OverallPmState {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            enabled: false,
            revision: 0,
            changed_at: None,
            home_key: None,
            notice: None,
        }
    }
}

/// Which PM a session is, while the switch is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Overall,
    /// The PM of the project with this key.
    Project(String),
}

pub fn directory() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/overall-pm")
}

fn state_path() -> PathBuf {
    directory().join("state.json")
}

/// The overall PM's repository.
pub fn home_root() -> PathBuf {
    let home = gwt_core::paths::gwt_home().join(HOME);
    dunce::canonicalize(&home).unwrap_or(home)
}

/// Whether `root` is the overall PM's repository and not a project.
pub fn is_home(root: &Path) -> bool {
    // Every other path is answered without touching the disk.
    root.ends_with(HOME) && (root == gwt_core::paths::gwt_home().join(HOME) || root == home_root())
}

pub fn project_key(root: &Path) -> String {
    gwt_core::pm_peer::project_dir(root)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A missing file means the switch was never used. An unreadable one is an
/// error: guessing could start a PM nobody asked for.
pub fn load() -> io::Result<OverallPmState> {
    let state: OverallPmState = match fs::read(state_path()) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error),
    };
    if state.schema_version != SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the overall PM state was written by another gwt version",
        ));
    }
    Ok(state)
}

/// Whether the overall PM is in use. An unreadable switch counts as off.
pub fn enabled() -> bool {
    load().is_ok_and(|state| state.enabled)
}

fn mutate(change: impl FnOnce(&mut OverallPmState)) -> io::Result<OverallPmState> {
    let path = state_path();
    fs::create_dir_all(directory())?;
    let _lock = NamedFileLock::acquire(&path.with_extension("lock"), "overall_pm_state")?;
    let mut state = load()?;
    let before = state.clone();
    change(&mut state);
    if state != before {
        state.revision += 1;
        state.changed_at = Some(UtcTimestamp::now().to_rfc3339());
        write_json(&path, &state)?;
    }
    Ok(state)
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    gwt_config::atomic::write_atomic(path, &text).map_err(io::Error::other)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Turn the overall PM on or off. Only this machine's own switch changes: the
/// projects' PMs, their conversations and the record stay as they are.
pub fn set_enabled(enabled: bool) -> io::Result<OverallPmState> {
    // Only a computer that already had projects is used to something else. A
    // project that cannot be read is a project too.
    let used_before = enabled
        && crate::machine_agent_settings::projects()
            .ok()
            .flatten()
            .is_none_or(|projects| !projects.is_empty());
    mutate(|state| {
        if enabled && !state.enabled && state.home_key.is_none() {
            state.notice.get_or_insert(used_before);
        }
        state.enabled = enabled;
    })
}

/// Whether the person is still to be told what the overall PM changes.
pub fn notice_waits() -> bool {
    load().is_ok_and(|state| state.enabled && state.notice == Some(true))
}

/// The person read it, and it is not said again.
pub fn notice_read() -> io::Result<()> {
    mutate(|state| state.notice = Some(false)).map(|_| ())
}

fn git(home: &Path, args: &[&str]) -> io::Result<()> {
    let output = gwt_core::process::hidden_command("git")
        .args([
            "-c",
            "user.name=gwt",
            "-c",
            "user.email=gwt@localhost",
            "-c",
            "commit.gpgsign=false",
            // The person's own hooks have no business in this repository.
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(home)
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "git {} failed in the overall PM's repository: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

const HOME_README: &str = "# Overall PM\n\n\
    gwt keeps this repository so that the Project Manager of this machine has a place to run.\n\
    It holds no work and is not one of your projects.\n";

/// Make sure the overall PM's repository exists and may run without a window
/// of its own, and return it. Safe to repeat.
pub fn prepare_home() -> io::Result<PathBuf> {
    let home = gwt_core::paths::gwt_home().join(HOME);
    fs::create_dir_all(&home)?;
    let home = home_root();
    if !home.join(".git").exists() {
        git(&home, &["init", "--quiet", "--initial-branch=main"])?;
    }
    if !home.join("README.md").exists() {
        fs::write(home.join("README.md"), HOME_README)?;
    }
    if git(&home, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
        git(&home, &["add", "README.md"])?;
        git(&home, &["commit", "--quiet", "--message", "Overall PM"])?;
    }
    let policy = execution::load(&home)?;
    if policy.choice != Some(Choice::Continue) {
        let receipt = execution::choose(
            &home,
            &ChoiceRequest {
                operation_id: uuid::Uuid::new_v4().to_string(),
                expected_revision: policy.revision,
                generation: 1,
                choice: Choice::Continue,
                consent_source_id: "overall-pm-switch".into(),
                actor: "gwt".into(),
                authorized_work_lineage: vec!["pm".into()],
            },
        )?;
        execution::record_effect(&home, &receipt.operation_id, EffectState::Confirmed, None)?;
    }
    let key = project_key(&home);
    mutate(|state| state.home_key = Some(key))?;
    Ok(home)
}

/// Which PM works in `worktree`, or nothing while the switch is off. The
/// caller has already checked that the session is that PM.
pub fn role(worktree: &Path) -> io::Result<Option<Role>> {
    let state = load()?;
    if !state.enabled {
        return Ok(None);
    }
    let key = project_key(worktree);
    Ok(Some(if state.home_key.as_ref() == Some(&key) {
        Role::Overall
    } else {
        Role::Project(key)
    }))
}

/// Where the standing instructions are that the user gave the overall PM.
pub fn standing_instructions_path() -> PathBuf {
    gwt_core::user_instruction::instructions_path(&home_root())
}

/// The same, for the PM that works in `worktree`: a project's PM follows them
/// too while there is an overall PM, and the overall PM has them as its own.
pub fn standing_instructions_for(worktree: &Path) -> Option<PathBuf> {
    matches!(role(worktree), Ok(Some(Role::Project(_)))).then(standing_instructions_path)
}

/// Whether the PM that works in `worktree` is the overall PM, on or off.
pub fn is_home_worktree(worktree: &Path) -> bool {
    load()
        .ok()
        .and_then(|state| state.home_key)
        .is_some_and(|key| key == project_key(worktree))
}

/// A project open in gwt, as the machine's session file lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenProject {
    pub key: String,
    pub name: String,
    pub root: PathBuf,
}

/// Every open project, without the overall PM's own repository.
pub fn open_projects() -> io::Result<Vec<OpenProject>> {
    let session =
        crate::persistence::load_session_state(&gwt_core::paths::gwt_session_state_path())?;
    let mut projects: Vec<OpenProject> = Vec::new();
    for tab in session.tabs {
        if tab.kind != ProjectKind::Git || is_home(&tab.project_root) {
            continue;
        }
        let key = project_key(&tab.project_root);
        if projects.iter().all(|project| project.key != key) {
            projects.push(OpenProject {
                key,
                name: tab.title,
                root: tab.project_root,
            });
        }
    }
    Ok(projects)
}

/// Resolve what the PM wrote as a target: a project key, an absolute path in
/// the project, or its displayed name when only one open project has it.
pub fn resolve_project(target: &str) -> io::Result<OpenProject> {
    let target = target.trim();
    let projects = open_projects()?;
    if let Some(project) = projects.iter().find(|project| project.key == target) {
        return Ok(project.clone());
    }
    if Path::new(target).is_absolute() {
        let key = project_key(Path::new(target));
        if let Some(project) = projects.iter().find(|project| project.key == key) {
            return Ok(project.clone());
        }
    }
    let mut named = projects.iter().filter(|project| project.name == target);
    match (named.next(), named.next()) {
        (Some(project), None) => Ok(project.clone()),
        (Some(_), Some(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("two open projects are named {target}; use the project key from pm.projects"),
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{target} is not an open project; run pm.projects for the open ones"),
        )),
    }
}

/// Whether `session_id` is the overall PM, by the registration in its own
/// store.
pub fn session_is_overall_pm(session_id: &str) -> io::Result<bool> {
    let state = load()?;
    Ok(state.enabled
        && state.home_key.is_some()
        && pm_registry::session_is_registered_pm(
            &pm_registry::pm_prefs_path_for_repo_path(&home_root()),
            session_id,
        ))
}

#[cfg(test)]
mod tests;
