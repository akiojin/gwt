//! Sharing request tasks between the machines of one person, persisted under
//! `[task_sharing]` in `~/.gwt/config.toml`.

use serde::{Deserialize, Serialize};

/// `[task_sharing]` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskSharingConfig {
    /// A git remote only this person can read, the same on every machine.
    /// Empty, the default, switches sharing off: nothing is read or sent.
    pub remote: String,
}

impl TaskSharingConfig {
    pub fn remote(&self) -> Option<&str> {
        Some(self.remote.trim()).filter(|remote| !remote.is_empty())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn off_until_a_remote_is_written() {
        let remote = |text: &str| {
            let settings: crate::Settings = toml::from_str(text).expect("settings");
            settings.task_sharing.remote().map(str::to_string)
        };
        assert_eq!(remote(""), None);
        assert_eq!(remote("[task_sharing]\nremote = \"  \"\n"), None);
        assert_eq!(
            remote("[task_sharing]\nremote = \"https://example.com/me/shared.git\"\n").as_deref(),
            Some("https://example.com/me/shared.git")
        );
    }
}
