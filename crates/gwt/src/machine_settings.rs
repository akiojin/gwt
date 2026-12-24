//! Machine-wide General and Measurement settings (SPEC settings-and-profiles
//! FR-024, FR-025 and FR-027).
//!
//! One read and one partial update over `~/.gwt/config.toml`:
//!
//! - [`crate::protocol::FrontendEvent::GetMachineSettings`]
//! - [`crate::protocol::FrontendEvent::UpdateMachineSettings`]
//!
//! Both answer with [`crate::protocol::BackendEvent::MachineSettings`]. A
//! refused change keeps the saved values and carries the reason in `error`.

use std::path::{Path, PathBuf};

use gwt_config::{PerfConfig, Settings};
use serde::{Deserialize, Serialize};

use crate::protocol::BackendEvent;

/// Longest log retention the setting accepts. Zero stays a config-file choice.
const MAX_RETENTION_DAYS: u32 = 3_650;

const INTERACTIVE_SHELLS: &[&str] = &["zsh", "bash", "fish", "sh", "ksh", "dash", "nu", "pwsh"];

/// Omitted fields keep the saved value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSettingsChange {
    /// An offered shell program, or an empty string for Automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_shell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_retention_days: Option<u32>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MachineSettingsError {
    #[error("this shell is not available on this computer")]
    UnknownShell,
    #[error("keep measurements for 1 to {MAX_RETENTION_DAYS} days")]
    InvalidRetention,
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
    if change
        .measurement_retention_days
        .is_some_and(|days| !(1..=MAX_RETENTION_DAYS).contains(&days))
    {
        return Err(MachineSettingsError::InvalidRetention);
    }
    Settings::update_at_path(path, |settings| {
        if let Some(shell) = shell {
            settings.terminal.shell = shell;
        }
        if let Some(enabled) = change.measurement_enabled {
            settings.perf.enabled = enabled;
        }
        if let Some(days) = change.measurement_retention_days {
            settings.perf.retention_days = days;
        }
        Ok(settings.perf.clone())
    })
    .map_err(|error| MachineSettingsError::Storage(error.to_string()))
}

/// `path` with the home directory written as `~`.
fn display_path(path: &Path, home: Option<&PathBuf>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

fn snapshot(path: &Path, shells: Vec<String>, error: Option<MachineSettingsError>) -> BackendEvent {
    let (settings, load_error) = match load(path) {
        Ok(settings) => (settings, None),
        Err(error) => (Settings::default(), Some(error)),
    };
    let directory = path.parent().unwrap_or(path);
    BackendEvent::MachineSettings {
        settings_directory: display_path(directory, gwt_config::home::user_home().as_ref()),
        terminal_shell: settings.terminal.shell,
        terminal_shells: shells,
        measurement_enabled: settings.perf.enabled,
        measurement_retention_days: settings.perf.retention_days,
        error: error.or(load_error).map(|error| error.to_string()),
    }
}

/// Answer `get_machine_settings`.
pub fn get_event(path: &Path) -> BackendEvent {
    snapshot(path, available_shells(), None)
}

/// Save, let the running collector follow, and answer with the saved state.
pub fn update_event(path: &Path, change: &MachineSettingsChange) -> BackendEvent {
    let shells = available_shells();
    let error = match apply_change(path, change, &shells) {
        Ok(perf) => {
            if change.measurement_enabled.is_some() || change.measurement_retention_days.is_some() {
                crate::perf::global::reconfigure(&perf);
            }
            None
        }
        Err(error) => Some(error),
    };
    snapshot(path, shells, error)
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
        ] {
            assert_eq!(apply_change(&path, &change, &shells()), Err(expected));
        }
        assert!(!path.exists());
    }

    #[test]
    fn the_settings_directory_is_shown_under_the_home_mark() {
        let home = PathBuf::from("/home/someone");
        assert_eq!(
            display_path(&home.join(".gwt"), Some(&home)),
            Path::new("~").join(".gwt").display().to_string()
        );
        assert_eq!(
            display_path(Path::new("/srv/gwt"), Some(&home)),
            Path::new("/srv/gwt").display().to_string()
        );
    }
}
