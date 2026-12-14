//! #8552 D-2/D-8. Only policy is shared. A project's registration, pause
//! and worktree history stay in its own file.
use super::{
    durable_atomic_write, load_pm_loop_state, with_pm_prefs_lock, PmLaunchProfile, PmRegistration,
    PmSettings,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Policy {
    auto_start: bool,
    loop_interval_secs: u64,
    launch_profile: Option<PmLaunchProfile>,
}

impl From<&PmSettings> for Policy {
    fn from(settings: &PmSettings) -> Self {
        Self {
            auto_start: settings.auto_start,
            loop_interval_secs: settings.loop_interval_secs,
            launch_profile: settings.launch_profile.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Prior {
    project: String,
    last_activity_ms: u64,
    policy: Policy,
}

#[derive(Serialize, Deserialize)]
struct Machine {
    settings: Policy,
    adopted_from: Option<String>,
    alternatives: Vec<Prior>,
    notified: bool,
}

fn machine_path(project: &Path) -> Option<PathBuf> {
    let projects = project.parent()?.parent()?.parent()?;
    if !project.ends_with("project-state/agents.json") || !projects.ends_with("projects") {
        return None;
    }
    Some(projects.parent()?.join("machine-state/pm-settings.json"))
}

/// Only the explicit schema transition may adopt the retired project files.
/// A clean install can still seed settings from its first new project.
pub(crate) fn migrate_legacy_pm_settings(home: &Path) -> io::Result<()> {
    let path = home.join("machine-state/pm-settings.json");
    if path.try_exists()? {
        return Ok(());
    }
    with_pm_prefs_lock(&path, || {
        if !path.try_exists()? {
            let machine = collect_policy(&path, "pm.json")?;
            if machine.adopted_from.is_some() {
                write(&path, &machine)?;
            }
        }
        Ok(())
    })
}

fn migrate(path: &Path) -> io::Result<Machine> {
    collect_policy(path, "agents.json")
}

/// D-8 chooses the source once. Creating the dedicated member must not choose
/// again based on later activity, or race a machine profile edit.
pub(crate) fn with_adopted_pm_settings<T>(
    operation: impl FnOnce(Option<&str>, PmLaunchProfile) -> io::Result<T>,
) -> io::Result<T> {
    let path = gwt_core::paths::gwt_home().join("machine-state/pm-settings.json");
    with_pm_prefs_lock(&path, || {
        let mut machine = read(&path)?;
        if !path.try_exists()? && machine.adopted_from.is_some() {
            write(&path, &machine)?;
        }
        let profile = PmSettings {
            launch_profile: machine.settings.launch_profile.clone(),
            ..Default::default()
        }
        .launch_profile_or_default();
        let result = operation(machine.adopted_from.as_deref(), profile)?;
        // Commit Traits first. A crash before this write leaves the original
        // value for retry, never a missing source for a partial conversion.
        if machine
            .settings
            .launch_profile
            .as_mut()
            .and_then(|profile| profile.reasoning.take())
            .is_some()
        {
            write(&path, &machine)?;
        }
        Ok(result)
    })
}

fn collect_policy(path: &Path, name: &str) -> io::Result<Machine> {
    // An assignment-only agents.json has no PM policy. Reading it as a
    // default PmPrefs would discard the first PM's explicit settings.
    #[derive(Deserialize)]
    struct Candidate {
        registration: Option<PmRegistration>,
        title_activity: Option<crate::pm_activity::PmActivityRecord>,
        settings: Option<PmSettings>,
    }

    let projects = path
        .parent()
        .and_then(Path::parent)
        .expect("machine-state home")
        .join("projects");
    let mut candidates = Vec::new();
    let entries = match fs::read_dir(projects) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let project = entry.path().join("project-state").join(name);
        // A first write in project A must not commit defaults while B's
        // pre-cutover policy still awaits adoption by the migration.
        if name == "agents.json" {
            crate::agent_registry::require_pm_storage_ready(&project)?;
        }
        if !project.is_file() {
            continue;
        }
        let prefs = match fs::read(&project)
            .and_then(|raw| serde_json::from_slice::<Candidate>(&raw).map_err(io::Error::other))
        {
            Ok(prefs) => prefs,
            Err(error) => {
                tracing::warn!(%error, path = %project.display(), "unreadable PM settings left in place");
                continue;
            }
        };
        if prefs.settings.is_none()
            && prefs.registration.is_none()
            && prefs.title_activity.is_none()
        {
            continue;
        }
        let activity =
            load_pm_loop_state(&project.with_file_name("pm-loop.json")).unwrap_or_default();
        let last_activity_ms = [
            activity.last_continued_at,
            activity.last_user_prompt_at,
            activity.last_wake_at,
            prefs.registration.and_then(|r| r.created_at),
        ]
        .into_iter()
        .flatten()
        .filter_map(|date| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&date).ok())
        .filter_map(|date| u64::try_from(date.timestamp_millis()).ok())
        .chain(prefs.title_activity.map(|a| a.updated_at_ms))
        .max()
        .unwrap_or_default();
        candidates.push(Prior {
            project: entry.file_name().to_string_lossy().into_owned(),
            last_activity_ms,
            policy: Policy::from(&prefs.settings.unwrap_or_default()),
        });
    }
    // Deterministic ties when old installations recorded no activity.
    candidates
        .sort_by(|a, b| (a.last_activity_ms, &a.project).cmp(&(b.last_activity_ms, &b.project)));
    let selected = candidates.pop();
    let settings = selected
        .as_ref()
        .map(|c| c.policy.clone())
        .unwrap_or_else(|| Policy::from(&PmSettings::default()));
    candidates.retain(|candidate| candidate.policy != settings);
    Ok(Machine {
        settings,
        adopted_from: selected.map(|c| c.project),
        alternatives: candidates,
        notified: false,
    })
}

fn read(path: &Path) -> io::Result<Machine> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => migrate(path),
        Err(error) => Err(error),
    }
}

/// Saving only auto-start policy does not designate a PM or a coding tool.
pub(crate) fn has_pm_source() -> io::Result<bool> {
    let path = gwt_core::paths::gwt_home().join("machine-state/pm-settings.json");
    if !path.try_exists()? {
        return Ok(false);
    }
    let machine = read(&path)?;
    Ok(machine.adopted_from.is_some() || machine.settings.launch_profile.is_some())
}

fn write(path: &Path, machine: &Machine) -> io::Result<()> {
    durable_atomic_write(
        path,
        &serde_json::to_vec_pretty(machine).map_err(io::Error::other)?,
    )
}

/// Status reads stay lock-free and never fsync (#8551). The first writer
/// or GUI notification commits the same migration under the machine lock.
pub(super) fn overlay(project: &Path, settings: &mut PmSettings) -> io::Result<()> {
    if let Some(path) = machine_path(project) {
        let policy = read(&path)?.settings;
        settings.auto_start = policy.auto_start;
        settings.loop_interval_secs = policy.loop_interval_secs;
        settings.launch_profile = policy.launch_profile;
    }
    Ok(())
}

pub(super) fn with_lock<T>(
    project: &Path,
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let Some(path) = machine_path(project) else {
        return operation();
    };
    with_pm_prefs_lock(&path, || {
        crate::agent_registry::require_pm_storage_ready(project)?;
        if !path.try_exists()? {
            write(&path, &migrate(&path)?)?;
        }
        operation()
    })
}

/// Caller holds the project and machine locks in that order.
pub(super) fn store(project: &Path, settings: &PmSettings) -> io::Result<bool> {
    let Some(path) = machine_path(project) else {
        return Ok(false);
    };
    let mut machine = read(&path)?;
    let next = Policy::from(settings);
    if machine.settings != next {
        machine.settings = next;
        write(&path, &machine)?;
    }
    Ok(true)
}

pub(super) fn is_managed(project: &Path) -> bool {
    machine_path(project).is_some()
}

/// Whole-project saves can seed an empty installation, but must never
/// overwrite a policy already migrated or changed from another project.
pub(super) fn ensure_migrated(project: &Path, initial: Option<&PmSettings>) -> io::Result<()> {
    let Some(path) = machine_path(project) else {
        return Ok(());
    };
    crate::agent_registry::require_pm_storage_ready(project)?;
    if path.try_exists()? {
        return Ok(());
    }
    with_pm_prefs_lock(&path, || {
        if !path.try_exists()? {
            let mut machine = migrate(&path)?;
            if let Some(initial) = initial.filter(|_| machine.adopted_from.is_none()) {
                machine.settings = Policy::from(initial);
            }
            write(&path, &machine)?;
        }
        Ok(())
    })
}

pub(super) fn notice(project: &Path) -> io::Result<Option<String>> {
    let Some(path) = machine_path(project) else {
        return Ok(None);
    };
    crate::agent_registry::require_pm_storage_ready(project)?;
    if path.try_exists()? {
        let prior = read(&path)?;
        if prior.notified || prior.alternatives.is_empty() {
            return Ok(None);
        }
    }
    with_pm_prefs_lock(&path, || {
        let mut machine = read(&path)?;
        if machine.notified || machine.alternatives.is_empty() {
            if !path.try_exists()? {
                write(&path, &machine)?;
            }
            return Ok(None);
        }
        let alternatives = machine
            .alternatives
            .iter()
            .map(|prior| {
                let policy = &prior.policy;
                let profile = policy
                    .launch_profile
                    .clone()
                    .unwrap_or_else(PmLaunchProfile::default_profile);
                format!(
                    "{} ({} / {} / {}, auto start {}, interval {}s)",
                    prior.project,
                    profile.agent_id,
                    profile.model.as_deref().unwrap_or("default"),
                    profile.reasoning.as_deref().unwrap_or("default"),
                    policy.auto_start,
                    policy.loop_interval_secs
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        machine.notified = true;
        write(&path, &machine)?;
        Ok(Some(format!("Project Manager settings now apply to all projects. Using the most recently active project {}. Previous settings saved in machine-state/pm-settings.json: {alternatives}.", machine.adopted_from.as_deref().unwrap_or_default())))
    })
}
