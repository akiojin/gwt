//! Removal of the worktrees of completed tasks (Issue #5767), persisted under
//! `[worktree_cleanup]` in `~/.gwt/config.toml`.
//!
//! Read at each decision, so an edit takes effect on the next Issues scan
//! without a restart.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What happens to a worktree once its Issue closes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeCleanupMode {
    /// Nothing is inspected and nothing is removed. The default: removal
    /// deletes local files, so somebody has to ask for it.
    #[default]
    Off,
    /// Report what `auto` would remove, and remove nothing.
    Propose,
    /// Remove what passes every check.
    Auto,
}

/// `[worktree_cleanup]` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeCleanupConfig {
    /// The mode of every project on this host without an entry below.
    pub mode: WorktreeCleanupMode,
    /// Per-project mode, keyed by `owner/repository`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, WorktreeCleanupMode>,
    /// Whether a person may clear things from the list of what can be cleared.
    /// Off, that screen only shows them.
    pub clear_from_list: bool,
    /// How many days the changes set aside before a cleanup are kept once all
    /// of them are merged. 0, the default, keeps them, and so does
    /// `clear_from_list` while it is off.
    pub saved_work_days: u32,
}

impl WorktreeCleanupConfig {
    /// Whether any project on this host can be anything but off. Lets a scan
    /// skip resolving the project's repository name.
    pub fn is_off_everywhere(&self) -> bool {
        self.mode == WorktreeCleanupMode::Off
            && self
                .projects
                .values()
                .all(|mode| *mode == WorktreeCleanupMode::Off)
    }

    /// The mode of `repository` (`owner/repository`, any letter case). A
    /// project whose repository is unknown while entries exist is off: one of
    /// them might be the entry that switches it off.
    pub fn mode_for(&self, repository: Option<&str>) -> WorktreeCleanupMode {
        if self.projects.is_empty() {
            return self.mode;
        }
        let Some(repository) = repository else {
            return WorktreeCleanupMode::Off;
        };
        self.projects
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(repository))
            .map_or(self.mode, |(_, mode)| *mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #5767: nothing is removed unless it is asked for, on the host or
    /// for one project, and one project can opt out of the host's choice.
    #[test]
    fn off_by_default_and_overridable_per_project() {
        let settings: crate::Settings = toml::from_str("").expect("empty settings");
        assert!(settings.worktree_cleanup.is_off_everywhere());
        assert!(!settings.worktree_cleanup.clear_from_list);
        assert_eq!(settings.worktree_cleanup.saved_work_days, 0);

        let settings: crate::Settings = toml::from_str(
            "[worktree_cleanup]\nmode = \"auto\"\n[worktree_cleanup.projects]\n\"Owner/Kept\" = \"off\"\n",
        )
        .expect("settings");
        let config = settings.worktree_cleanup;
        assert_eq!(
            config.mode_for(Some("owner/other")),
            WorktreeCleanupMode::Auto
        );
        assert_eq!(
            config.mode_for(Some("owner/kept")),
            WorktreeCleanupMode::Off
        );
        assert_eq!(config.mode_for(None), WorktreeCleanupMode::Off);

        let config = WorktreeCleanupConfig {
            projects: BTreeMap::from([("owner/one".to_string(), WorktreeCleanupMode::Propose)]),
            ..Default::default()
        };
        assert!(!config.is_off_everywhere());
        assert_eq!(
            config.mode_for(Some("owner/other")),
            WorktreeCleanupMode::Off
        );
    }
}
