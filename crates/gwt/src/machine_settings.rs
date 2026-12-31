//! Machine-wide General and Measurement settings (SPEC settings-and-profiles
//! FR-027, FR-028 and FR-030).
//!
//! One read and one partial update over `~/.gwt/config.toml`, how much work
//! runs at once, which [`crate::machine_agent_settings`] keeps, and its speed,
//! which [`crate::execution_environments`] keeps:
//!
//! - [`crate::protocol::FrontendEvent::GetMachineSettings`]
//! - [`crate::protocol::FrontendEvent::UpdateMachineSettings`]
//!
//! Both answer with [`crate::protocol::BackendEvent::MachineSettings`]. A
//! refused change keeps the saved values and carries the reason in `error`.

use std::path::{Path, PathBuf};

use gwt_config::{OpenScreen, PerfConfig, ScreenLanguage, Settings, WorktreeCleanupMode};
use serde::{Deserialize, Serialize};

use crate::{agent_names::TraitSpeed, protocol::BackendEvent};

/// Longest log retention the setting accepts. Zero stays a config-file choice.
const MAX_RETENTION_DAYS: u32 = 3_650;

/// The most tasks at once that this setting accepts. A larger number that an
/// earlier version saved stays until another one is chosen.
pub(crate) const MAX_WORKERS: usize = 32;

/// The largest amount of tokens a day that can be asked about, in millions.
const MAX_DAILY_TOKENS: u32 = 1_000_000;

const INTERACTIVE_SHELLS: &[&str] = &["zsh", "bash", "fish", "sh", "ksh", "dash", "nu", "pwsh"];

/// Omitted fields keep the saved value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSettingsChange {
    /// An offered shell program, or an empty string for Automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_shell: Option<String>,
    /// Where new projects are put, or an empty string for Automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects_folder: Option<String>,
    /// What gwt shows when it is opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_screen: Option<OpenScreen>,
    /// The language of gwt's own screens: `en`, `ja` or `zh-Hans`, or an empty
    /// string to follow this computer (screen-languages FR-002).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_retention_days: Option<u32>,
    /// How many tasks run at once on this computer (work-slots FR-004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_count: Option<usize>,
    /// Start fewer of them while the computer is busy (work-slots FR-005).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower_when_busy: Option<bool>,
    /// The speed of the Project Manager and of every task (work-slots FR-016).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<TraitSpeed>,
    /// Allow a speed that is paid on top of the plan. Only the person's own
    /// press gets here: no Project Manager operation takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_speed_allowed: Option<bool>,
    /// What happens to the worktree of a completed task, for every project
    /// without a choice of its own (worktree-cleanup FR-022). Only the
    /// person's own press gets here: no Project Manager operation takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_cleanup: Option<WorktreeCleanupMode>,
    /// Tell the person when this computer used this many million tokens in a
    /// day (settings-and-profiles FR-030). Zero tells nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_tokens_millions: Option<u32>,
    /// The person has read that agents are no longer registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_notice_read: Option<bool>,
    /// The person has read what the overall Project Manager changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overall_pm_notice_read: Option<bool>,
    /// What the person answered to Claude Code's notice for one account
    /// (agent-management FR-261).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass_answer: Option<crate::bypass_notice::BypassAnswer>,
}

/// How many tasks at once every way to change the number accepts.
pub(crate) fn valid_worker_count(count: usize) -> bool {
    (1..=MAX_WORKERS).contains(&count)
}

impl MachineSettingsChange {
    /// Whether every number is one that can be saved.
    pub fn check_numbers(&self) -> Result<(), MachineSettingsError> {
        if self
            .measurement_retention_days
            .is_some_and(|days| !(1..=MAX_RETENTION_DAYS).contains(&days))
        {
            return Err(MachineSettingsError::InvalidRetention);
        }
        if self
            .worker_count
            .is_some_and(|count| !valid_worker_count(count))
        {
            return Err(MachineSettingsError::InvalidWorkerCount);
        }
        if self
            .daily_tokens_millions
            .is_some_and(|millions| millions > MAX_DAILY_TOKENS)
        {
            return Err(MachineSettingsError::InvalidDailyTokens);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MachineSettingsError {
    #[error("this shell is not available on this computer")]
    UnknownShell,
    #[error("choose a folder on this computer by its full path")]
    FolderNotAbsolute,
    #[error("this is a file, not a folder")]
    NotAFolder,
    #[error("gwt cannot write there; choose another folder")]
    NotWritable,
    #[error("gwt has no words for this language")]
    UnknownLanguage,
    #[error("keep measurements for 1 to {MAX_RETENTION_DAYS} days")]
    InvalidRetention,
    #[error("choose a number from 1 to {MAX_WORKERS}")]
    InvalidWorkerCount,
    #[error("choose at most {MAX_DAILY_TOKENS} million tokens a day")]
    InvalidDailyTokens,
    #[error("config storage error: {0}")]
    Storage(String),
}

/// Shells this computer offers for new terminals, as program paths.
pub fn available_shells() -> Vec<String> {
    #[cfg(windows)]
    {
        ["pwsh", "powershell", "cmd"]
            .into_iter()
            .filter(|shell| gwt_core::process::command_exists(shell))
            .map(str::to_string)
            .collect()
    }
    #[cfg(not(windows))]
    {
        let registered = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        let login = gwt_core::env::var("SHELL").ok();
        interactive_shells(login.as_deref(), &registered, |path| path.is_file())
    }
}

/// The login shell first, then `/etc/shells` in its order. Entries that are no
/// interactive shell (`nologin`, `git-shell`, multiplexers) are left out, and
/// one shell registered under several directories is offered once.
#[cfg_attr(windows, allow(dead_code))]
fn interactive_shells(
    login: Option<&str>,
    registered: &str,
    exists: impl Fn(&Path) -> bool,
) -> Vec<String> {
    let mut names = std::collections::HashSet::new();
    login
        .into_iter()
        .chain(registered.lines())
        .map(str::trim)
        .filter(|line| line.starts_with('/'))
        .filter(|line| {
            let path = Path::new(line);
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                return false;
            };
            INTERACTIVE_SHELLS.contains(&name) && exists(path) && names.insert(name.to_string())
        })
        .map(str::to_string)
        .collect()
}

/// The saved shell, when this computer still offers it.
///
/// Read when a terminal opens, so an unreadable config or a removed shell
/// falls back to Automatic instead of refusing the terminal.
pub fn preferred_shell() -> Option<String> {
    let saved = Settings::load().ok()?.terminal.shell?;
    available_shells().into_iter().find(|shell| *shell == saved)
}

/// Where a new project is put on this computer: the folder the person chose,
/// or the one that holds the project used last, or `~/Workspace`.
///
/// Only the start for a new project. It is read when one is added, so an
/// unreadable config falls back instead of refusing the project.
pub fn projects_folder(
    config: &Path,
    last_used: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    load(config)
        .ok()
        .and_then(|settings| settings.projects_folder)
        .or_else(|| last_used.and_then(Path::parent).map(Path::to_path_buf))
        .or_else(|| home.map(|home| home.join("Workspace")))
}

/// The folder a person chose. It may not exist yet: cloning makes it.
fn chosen_folder(value: &str, home: Option<&Path>) -> Result<PathBuf, MachineSettingsError> {
    let path = crate::home_path::expanded(home, value).unwrap_or_else(|| PathBuf::from(value));
    if !path.is_absolute() {
        return Err(MachineSettingsError::FolderNotAbsolute);
    }
    // The nearest part that exists decides whether the rest can be made.
    match path.ancestors().find(|part| part.exists()) {
        Some(part) if !part.is_dir() => Err(MachineSettingsError::NotAFolder),
        Some(part) if !can_write(part) => Err(MachineSettingsError::NotWritable),
        _ => Ok(path),
    }
}

/// Whether this user may add something to the folder. Asks the system and
/// writes nothing.
#[cfg(unix)]
fn can_write(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(folder.as_os_str().as_bytes())
        // SAFETY: `path` is a valid NUL-terminated string for the whole call.
        .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
}

/// Windows answers only when something is written, so cloning reports it.
#[cfg(not(unix))]
fn can_write(_folder: &Path) -> bool {
    true
}

/// What a person should know before projects go to `folder`: it works, but it
/// can cause trouble later.
fn folder_note(folder: &Path, home: Option<&Path>) -> Option<String> {
    let names: Vec<_> = folder
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    let synced = |service: &str, how: &str| {
        Some(format!(
            "{service} {how} this folder. Files can collide while it syncs, and a project can break or slow down."
        ))
    };
    if names.iter().any(|name| name == "Mobile Documents") {
        return synced("iCloud", "syncs");
    }
    for (service, start) in [
        ("OneDrive", "OneDrive"),
        ("Dropbox", "Dropbox"),
        ("Google Drive", "Google Drive"),
        ("Google Drive", "GoogleDrive"),
    ] {
        if names.iter().any(|name| name.starts_with(start)) {
            return synced(service, "syncs");
        }
    }
    // macOS can keep these two in iCloud, and their path does not tell.
    if cfg!(target_os = "macos")
        && home.is_some_and(|home| {
            ["Desktop", "Documents"]
                .iter()
                .any(|name| folder.starts_with(home.join(name)))
        })
    {
        return synced("iCloud", "may sync");
    }
    ["/Volumes", "/media", "/run/media"]
        .iter()
        .any(|drives| folder.starts_with(drives))
        .then(|| {
            "This is on an external drive. While it is disconnected, the projects in it cannot be opened."
                .to_owned()
        })
}

/// The address that opening gwt shows, from the address of its Home. Read when
/// gwt is opened, so an unreadable config opens Home.
///
/// Only the browser knows its last screen, so Home gets the question.
pub fn open_url(config: &Path, home_url: &str) -> String {
    let last = load(config).is_ok_and(|settings| settings.open_screen == OpenScreen::Last);
    if !last {
        return home_url.to_string();
    }
    format!("{}/?view=last", home_url.trim_end_matches('/'))
}

fn load(path: &Path) -> Result<Settings, MachineSettingsError> {
    if !path.exists() {
        return Ok(Settings::default());
    }
    Settings::load_from_path(path).map_err(|error| MachineSettingsError::Storage(error.to_string()))
}

/// Validate the whole change, then save it in one write.
pub fn apply_change(
    path: &Path,
    change: &MachineSettingsChange,
    shells: &[String],
) -> Result<PerfConfig, MachineSettingsError> {
    let shell = match change.terminal_shell.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(shell) if shells.iter().any(|offered| offered == shell) => {
            Some(Some(shell.to_string()))
        }
        Some(_) => return Err(MachineSettingsError::UnknownShell),
    };
    let folder = match change.projects_folder.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(value) => Some(Some(chosen_folder(
            value,
            gwt_config::home::user_home().as_deref(),
        )?)),
    };
    let language = match change.screen_language.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(tag) => Some(Some(
            ScreenLanguage::from_tag(tag)
                .ok_or(MachineSettingsError::UnknownLanguage)?
                .tag()
                .to_string(),
        )),
    };
    change.check_numbers()?;
    Settings::update_at_path(path, |settings| {
        if let Some(shell) = shell {
            settings.terminal.shell = shell;
        }
        if let Some(folder) = folder {
            settings.projects_folder = folder;
        }
        if let Some(screen) = change.open_screen {
            settings.open_screen = screen;
        }
        if let Some(language) = language {
            settings.screen_language = language;
        }
        if let Some(enabled) = change.measurement_enabled {
            settings.perf.enabled = enabled;
        }
        if let Some(days) = change.measurement_retention_days {
            settings.perf.retention_days = days;
        }
        if let Some(mode) = change.worktree_cleanup {
            settings.worktree_cleanup.mode = mode;
        }
        if let Some(millions) = change.daily_tokens_millions {
            settings.daily_tokens_millions = (millions > 0).then_some(millions);
        }
        Ok(settings.perf.clone())
    })
    .map_err(|error| MachineSettingsError::Storage(error.to_string()))
}

/// Save how much runs at once, and have as many places for it.
fn set_workers(change: &MachineSettingsChange) -> Result<(), MachineSettingsError> {
    if change.worker_count.is_none() && change.lower_when_busy.is_none() {
        return Ok(());
    }
    crate::machine_agent_settings::set_workers(
        change.worker_count,
        change.lower_when_busy,
        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
    )
    .and_then(|policy| {
        policy
            .worker_count
            .map_or(Ok(true), crate::agent_names::ensure_places)
    })
    .map(|_| ())
    .map_err(|error| MachineSettingsError::Storage(error.to_string()))
}

fn set_speed(change: &MachineSettingsChange) -> Result<(), MachineSettingsError> {
    if let Some(answer) = &change.bypass_answer {
        crate::bypass_notice::answer(answer)
            .map_err(|error| MachineSettingsError::Storage(error.to_string()))?;
    }
    if change.overall_pm_notice_read == Some(true) {
        crate::overall_pm::notice_read()
            .map_err(|error| MachineSettingsError::Storage(error.to_string()))?;
    }
    let read = change.registration_notice_read == Some(true);
    if change.speed.is_none() && change.paid_speed_allowed.is_none() && !read {
        return Ok(());
    }
    crate::execution_environments::mutate(|store| {
        store.speed = change.speed.or(store.speed);
        store.paid_speed_allowed = change
            .paid_speed_allowed
            .unwrap_or(store.paid_speed_allowed);
        if read {
            store.registration_notice = Some(false);
        }
        Ok(())
    })
    .map(|_| ())
    .map_err(|error| MachineSettingsError::Storage(error.to_string()))
}

fn snapshot(
    path: &Path,
    last_used: Option<&Path>,
    shells: Vec<String>,
    error: Option<MachineSettingsError>,
) -> BackendEvent {
    let (settings, load_error) = match load(path) {
        Ok(settings) => (settings, None),
        Err(error) => (Settings::default(), Some(error)),
    };
    let directory = path.parent().unwrap_or(path);
    let home = gwt_config::home::user_home();
    let folder = projects_folder(path, last_used, home.as_deref());
    // Unknown until every project could be read once, as after an update.
    let workers = crate::machine_agent_settings::load().ok().flatten();
    let store = crate::execution_environments::load().unwrap_or_default();
    BackendEvent::MachineSettings {
        worker_count: workers.as_ref().and_then(|policy| policy.worker_count),
        lower_when_busy: workers.is_none_or(|policy| policy.lowers_when_busy()),
        speed: store.speed.unwrap_or(TraitSpeed::Normal),
        paid_speed_allowed: store.paid_speed_allowed,
        registration_notice: store.registration_notice == Some(true),
        overall_pm_notice: crate::overall_pm::notice_waits(),
        bypass_question: crate::bypass_notice::question(),
        earlier_personalities: crate::earlier_agents::personalities().unwrap_or_default(),
        settings_directory: crate::home_path::shown(directory),
        projects_folder_note: folder
            .as_deref()
            .and_then(|folder| folder_note(folder, home.as_deref())),
        projects_folder: folder.map(|folder| crate::home_path::shown(&folder)),
        open_screen: settings.open_screen,
        screen_language: settings.screen_language,
        terminal_shell: settings.terminal.shell,
        terminal_shells: shells,
        measurement_enabled: settings.perf.enabled,
        measurement_retention_days: settings.perf.retention_days,
        worktree_cleanup: settings.worktree_cleanup.mode,
        daily_tokens_millions: settings.daily_tokens_millions,
        error: error.or(load_error).map(|error| error.to_string()),
    }
}

/// Answer `look_at_projects_folder`: what a person should know while they are
/// still choosing. The first save says the same.
pub fn look_at_folder(folder: String) -> BackendEvent {
    let home = gwt_config::home::user_home();
    let (note, error) = match chosen_folder(folder.trim(), home.as_deref()) {
        Ok(path) => {
            let made = (!path.exists())
                .then_some("This folder is not there yet. gwt makes it with the first project.");
            let notes = [made.map(str::to_owned), folder_note(&path, home.as_deref())];
            let notes: Vec<_> = notes.into_iter().flatten().collect();
            ((!notes.is_empty()).then(|| notes.join(" ")), None)
        }
        Err(error) => (None, Some(error.to_string())),
    };
    BackendEvent::ProjectsFolderLook {
        folder,
        note,
        error,
    }
}

/// Answer `get_machine_settings`. `last_used` is the project used last.
pub fn get_event(path: &Path, last_used: Option<&Path>) -> BackendEvent {
    snapshot(path, last_used, available_shells(), None)
}

/// Save, let the running collector follow, and answer with the saved state.
pub fn update_event(
    path: &Path,
    last_used: Option<&Path>,
    change: &MachineSettingsChange,
) -> BackendEvent {
    let shells = available_shells();
    let error = match apply_change(path, change, &shells) {
        Ok(perf) => {
            if change.measurement_enabled.is_some() || change.measurement_retention_days.is_some() {
                crate::perf::global::reconfigure(&perf);
            }
            set_workers(change).and_then(|()| set_speed(change)).err()
        }
        Err(error) => Some(error),
    };
    snapshot(path, last_used, shells, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shells() -> Vec<String> {
        vec!["/bin/zsh".into(), "/bin/bash".into()]
    }

    #[test]
    fn offered_shells_are_installed_interactive_shells_with_the_login_shell_first() {
        let registered = "# shells\n/bin/sh\n/bin/bash\n/usr/bin/bash\n/usr/bin/git-shell\n\
                          /usr/sbin/nologin\n/bin/fish\nzsh\n";
        let offered = interactive_shells(Some("/opt/homebrew/bin/bash"), registered, |path| {
            path != Path::new("/bin/fish")
        });
        assert_eq!(offered, ["/opt/homebrew/bin/bash", "/bin/sh"]);
        assert!(interactive_shells(None, "", |_| true).is_empty());
    }

    #[test]
    fn each_field_is_saved_alone_and_survives_the_next_change() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        std::fs::write(
            &path,
            "debug = true\n[perf]\nretention_days = 0\nself_budget_cpu_percent = 2.0\n",
        )
        .unwrap();
        let change = |change| apply_change(&path, &change, &shells()).unwrap();

        change(MachineSettingsChange {
            terminal_shell: Some("/bin/bash".into()),
            ..Default::default()
        });
        let perf = change(MachineSettingsChange {
            measurement_enabled: Some(false),
            ..Default::default()
        });
        assert_eq!((perf.enabled, perf.retention_days), (false, 0));
        change(MachineSettingsChange {
            daily_tokens_millions: Some(500),
            ..Default::default()
        });
        assert_eq!(load(&path).unwrap().daily_tokens_millions, Some(500));
        change(MachineSettingsChange {
            daily_tokens_millions: Some(0),
            ..Default::default()
        });
        assert_eq!(load(&path).unwrap().daily_tokens_millions, None);
        assert_eq!(
            apply_change(
                &path,
                &MachineSettingsChange {
                    daily_tokens_millions: Some(MAX_DAILY_TOKENS + 1),
                    ..Default::default()
                },
                &shells()
            ),
            Err(MachineSettingsError::InvalidDailyTokens)
        );
        change(MachineSettingsChange {
            measurement_retention_days: Some(90),
            ..Default::default()
        });

        let saved = Settings::load_from_path(&path).unwrap();
        assert_eq!(saved.terminal.shell.as_deref(), Some("/bin/bash"));
        assert!(!saved.perf.enabled);
        assert_eq!(saved.perf.retention_days, 90);
        assert_eq!(saved.perf.self_budget_cpu_percent, 2.0);
        assert!(saved.debug);

        change(MachineSettingsChange {
            terminal_shell: Some(String::new()),
            ..Default::default()
        });
        assert_eq!(
            Settings::load_from_path(&path).unwrap().terminal.shell,
            None
        );
    }

    /// settings-and-profiles FR-036: a folder is judged while it is chosen, as
    /// a save would, and nothing is made for it.
    #[test]
    fn a_folder_is_looked_at_before_it_is_saved() {
        let temp = tempfile::tempdir().unwrap();
        let look = |folder: &Path| match look_at_folder(folder.display().to_string()) {
            BackendEvent::ProjectsFolderLook { note, error, .. } => (note, error),
            other => panic!("{other:?}"),
        };
        assert_eq!(look(temp.path()), (None, None));
        let new = temp.path().join("OneDrive/Projects");
        let note = look(&new).0.unwrap();
        assert!(
            note.contains("not there yet") && note.contains("OneDrive"),
            "{note}"
        );
        assert!(!new.exists());
        let file = temp.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(look(&file).1.unwrap().contains("not a folder"));
        assert!(look(Path::new("relative")).1.is_some());
    }

    /// worktree-cleanup FR-022: off until the person chooses, and a project's
    /// own choice stays.
    #[test]
    fn the_cleanup_of_this_computer_leaves_the_choice_of_a_project() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let path = home.path().join("config.toml");
        let mode = |event| match event {
            BackendEvent::MachineSettings {
                worktree_cleanup,
                error: None,
                ..
            } => worktree_cleanup,
            other => panic!("{other:?}"),
        };
        assert_eq!(mode(get_event(&path, None)), WorktreeCleanupMode::Off);
        assert!(!path.exists(), "looking writes nothing");
        std::fs::write(
            &path,
            "debug = true\n[worktree_cleanup.projects]\n\"owner/kept\" = \"off\"\n",
        )
        .unwrap();
        let change = serde_json::from_value(serde_json::json!({"worktree_cleanup": "auto"}));
        assert_eq!(
            mode(update_event(&path, None, &change.unwrap())),
            WorktreeCleanupMode::Auto
        );
        let saved = Settings::load_from_path(&path).unwrap();
        assert!(saved.debug);
        assert_eq!(
            saved.worktree_cleanup.mode_for(Some("owner/kept")),
            WorktreeCleanupMode::Off
        );
    }

    #[test]
    fn the_language_of_the_screens_is_a_choice_that_gwt_has_words_for() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config.toml");
        let choose = |language: &str| {
            let change = MachineSettingsChange {
                screen_language: Some(language.into()),
                ..Default::default()
            };
            apply_change(&config, &change, &shells())
        };
        let saved = || Settings::load_from_path(&config).unwrap();
        choose("zh-hans").unwrap();
        assert_eq!(saved().screen_language.as_deref(), Some("zh-Hans"));
        assert_eq!(
            choose("fr").unwrap_err(),
            MachineSettingsError::UnknownLanguage
        );
        assert_eq!(
            saved().shown_language(),
            ScreenLanguage::SimplifiedChinese,
            "a refused choice changes nothing"
        );
        choose("").unwrap();
        assert_eq!(saved().screen_language, None);
        assert_eq!(saved().ai.language, Settings::default().ai.language);
    }

    #[test]
    fn gwt_opens_on_home_until_the_last_screen_is_chosen() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config.toml");
        let url = || open_url(&config, "http://127.0.0.1:4000/");
        assert_eq!(url(), "http://127.0.0.1:4000/");
        let choose = |screen| {
            apply_change(
                &config,
                &MachineSettingsChange {
                    open_screen: Some(screen),
                    ..Default::default()
                },
                &shells(),
            )
            .unwrap()
        };
        choose(OpenScreen::Last);
        assert_eq!(url(), "http://127.0.0.1:4000/?view=last");
        choose(OpenScreen::Home);
        assert_eq!(url(), "http://127.0.0.1:4000/");
        std::fs::write(&config, "open_screen = [").unwrap();
        assert_eq!(url(), "http://127.0.0.1:4000/");
    }

    #[test]
    fn new_projects_go_to_the_chosen_folder_then_beside_the_last_one_then_home() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config.toml");
        let home = directory.path().join("home");
        let last = directory.path().join("work").join("app");
        let place = |last: Option<&Path>| projects_folder(&config, last, Some(&home)).unwrap();
        assert_eq!(place(None), home.join("Workspace"));
        assert_eq!(place(Some(&last)), directory.path().join("work"));

        let choose = |folder: &str| {
            apply_change(
                &config,
                &MachineSettingsChange {
                    projects_folder: Some(folder.into()),
                    ..Default::default()
                },
                &shells(),
            )
        };
        // It need not exist yet, and nothing is made or moved here.
        let chosen = directory.path().join("new").join("projects");
        choose(chosen.to_str().unwrap()).unwrap();
        assert_eq!(place(Some(&last)), chosen);
        assert!(!chosen.exists());

        assert_eq!(
            choose("projects"),
            Err(MachineSettingsError::FolderNotAbsolute)
        );
        let under_a_file = config.join("projects");
        assert_eq!(
            choose(under_a_file.to_str().unwrap()),
            Err(MachineSettingsError::NotAFolder)
        );
        assert_eq!(place(None), chosen);

        choose("").unwrap();
        assert_eq!(place(Some(&last)), directory.path().join("work"));
    }

    #[test]
    fn a_folder_that_can_cause_trouble_later_says_so() {
        let note = |folder: &str| folder_note(Path::new(folder), Some(Path::new("/home/dev")));
        assert_eq!(note("/home/dev/Workspace"), None);
        for (folder, says) in [
            (
                "/home/dev/Library/Mobile Documents/com~apple~CloudDocs/code",
                "iCloud syncs",
            ),
            ("/home/dev/OneDrive - Example/code", "OneDrive syncs"),
            ("/home/dev/Dropbox/code", "Dropbox syncs"),
            ("/Volumes/Work/code", "external drive"),
        ] {
            assert!(note(folder).unwrap().contains(says), "{folder}");
        }
    }

    #[test]
    fn a_folder_may_be_written_from_the_home_mark() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path();
        assert_eq!(chosen_folder("~/code", Some(home)), Ok(home.join("code")));
        assert_eq!(chosen_folder("~", Some(home)), Ok(home.to_path_buf()));
        // Another person's home is not this one.
        assert_eq!(
            chosen_folder("~someone/code", Some(home)),
            Err(MachineSettingsError::FolderNotAbsolute)
        );
    }

    #[test]
    fn a_refused_change_writes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        for (change, expected) in [
            (
                MachineSettingsChange {
                    terminal_shell: Some("/tmp/not-offered".into()),
                    measurement_enabled: Some(false),
                    ..Default::default()
                },
                MachineSettingsError::UnknownShell,
            ),
            (
                MachineSettingsChange {
                    measurement_retention_days: Some(0),
                    ..Default::default()
                },
                MachineSettingsError::InvalidRetention,
            ),
            (
                MachineSettingsChange {
                    worker_count: Some(MAX_WORKERS + 1),
                    measurement_enabled: Some(false),
                    ..Default::default()
                },
                MachineSettingsError::InvalidWorkerCount,
            ),
        ] {
            assert_eq!(apply_change(&path, &change, &shells()), Err(expected));
        }
        assert!(!path.exists());
    }

    /// work-slots FR-004 and FR-005: this computer has one number and one
    /// switch, and each is saved without the other.
    #[test]
    fn how_much_runs_at_once_is_saved_beside_the_other_settings() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let path = home.path().join("config.toml");
        let answered = |change: &MachineSettingsChange| match update_event(&path, None, change) {
            BackendEvent::MachineSettings {
                worker_count,
                lower_when_busy,
                error,
                ..
            } => (worker_count, lower_when_busy, error.is_some()),
            other => panic!("{other:?}"),
        };
        let count = |count| MachineSettingsChange {
            worker_count: Some(count),
            ..Default::default()
        };
        assert_eq!(answered(&count(3)), (Some(3), true, false));
        let fixed = MachineSettingsChange {
            lower_when_busy: Some(false),
            ..Default::default()
        };
        assert_eq!(answered(&fixed), (Some(3), false, false));
        assert_eq!(answered(&count(0)), (Some(3), false, true));
        assert_eq!(
            answered(&MachineSettingsChange::default()),
            (Some(3), false, false)
        );
    }

    /// work-slots FR-025: said until it is read, and then never again.
    #[test]
    fn the_registration_notice_is_said_once() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let path = home.path().join("config.toml");
        let said = |change: serde_json::Value| {
            let change = serde_json::from_value(change).unwrap();
            match update_event(&path, None, &change) {
                BackendEvent::MachineSettings {
                    registration_notice,
                    error: None,
                    ..
                } => registration_notice,
                other => panic!("{other:?}"),
            }
        };
        assert!(!said(serde_json::json!({})));
        crate::execution_environments::mutate(|store| {
            store.registration_notice = Some(true);
            Ok(())
        })
        .unwrap();
        assert!(said(serde_json::json!({})));
        assert!(said(serde_json::json!({"speed": "fast"})));
        assert!(!said(serde_json::json!({"registration_notice_read": true})));
        assert!(!said(serde_json::json!({})));
    }

    /// first-run-setup FR-023: a computer with projects is told once what the
    /// overall Project Manager changes; a new one has nothing to compare.
    #[test]
    fn what_the_overall_pm_changes_is_said_once_to_a_computer_in_use() {
        for in_use in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let path = home.path().join("config.toml");
            let said = |change: serde_json::Value| {
                let change = serde_json::from_value(change).unwrap();
                match update_event(&path, None, &change) {
                    BackendEvent::MachineSettings {
                        overall_pm_notice,
                        error: None,
                        ..
                    } => overall_pm_notice,
                    other => panic!("{other:?}"),
                }
            };
            if in_use {
                let project = gwt_core::paths::gwt_projects_dir().join("a/project-state");
                std::fs::create_dir_all(&project).unwrap();
                std::fs::write(project.join("issue-monitor.json"), "{}").unwrap();
            }
            assert!(!said(serde_json::json!({})), "nothing changed yet");
            crate::overall_pm::set_enabled(true).unwrap();
            assert_eq!(said(serde_json::json!({})), in_use);
            assert_eq!(said(serde_json::json!({"speed": "fast"})), in_use);
            assert!(!said(serde_json::json!({"overall_pm_notice_read": true})));
            crate::overall_pm::set_enabled(false).unwrap();
            crate::overall_pm::set_enabled(true).unwrap();
            assert!(!said(serde_json::json!({})), "never a second time");
        }
    }

    /// first-run-setup FR-053: the question goes with its answer, and an
    /// answer for an account that is not here is said to be lost.
    #[test]
    fn the_notice_of_claude_code_is_asked_until_it_is_answered() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        crate::execution_environments::mutate(|store| {
            store.was_signed_in("claude");
            Ok(())
        })
        .unwrap();
        let signed_in = r#"{"oauthAccount":{"accountUuid":"fixture"}}"#;
        std::fs::write(home.path().join(".claude.json"), signed_in).unwrap();
        let path = home.path().join("config.toml");
        let said = |change: serde_json::Value| {
            let change = serde_json::from_value(change).unwrap();
            match update_event(&path, None, &change) {
                BackendEvent::MachineSettings {
                    bypass_question,
                    error,
                    ..
                } => (bypass_question, error),
                other => panic!("{other:?}"),
            }
        };
        let answer = |id: &str, owner: Option<String>| serde_json::json!({"bypass_answer": {"account_id": id, "owner": owner, "accept": true}});
        let (asked, error) = said(answer("claude-9", None));
        assert!(error.is_some());
        let asked = asked.expect("nobody answered it");
        assert_eq!(
            (asked.account_id.as_str(), asked.account.as_str()),
            ("claude", "Claude Code 1")
        );
        assert_eq!(said(answer("claude", asked.owner)), (None, None));
    }

    /// work-slots FR-016: one speed, and paying for one is a choice of its own.
    #[test]
    fn the_speed_is_one_for_this_computer_and_never_pays_by_itself() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let path = home.path().join("config.toml");
        let answered = |change: serde_json::Value| {
            let change = serde_json::from_value(change).unwrap();
            match update_event(&path, None, &change) {
                BackendEvent::MachineSettings {
                    speed,
                    paid_speed_allowed,
                    error: None,
                    ..
                } => (speed, paid_speed_allowed),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(answered(serde_json::json!({})), (TraitSpeed::Normal, false));
        assert_eq!(
            answered(serde_json::json!({"speed": "fast"})),
            (TraitSpeed::Fast, false)
        );
        assert_eq!(
            answered(serde_json::json!({"paid_speed_allowed": true})),
            (TraitSpeed::Fast, true)
        );
        assert_eq!(
            answered(serde_json::json!({"speed": "normal"})),
            (TraitSpeed::Normal, true)
        );
    }
}
