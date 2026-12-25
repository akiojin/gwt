//! `[developer_mode]`: detailed diagnostic records (SPEC developer-mode).

use serde::{Deserialize, Serialize};

/// Which measurements a time-limited capture keeps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeveloperCaptureScope {
    #[default]
    All,
    EventLoop,
    Operations,
    Routes,
    /// What gwt sent to its screens: kinds and sizes, never the content.
    Sent,
}

/// `[developer_mode]` settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeveloperModeConfig {
    /// Write the detailed records to the canonical log. Never switches itself
    /// off (FR-007).
    pub enabled: bool,
    /// Capture the next start once. gwt clears it when that start uses it.
    pub capture_next_start: Option<DeveloperCaptureScope>,
    /// Share of one core the detailed records may use before they thin out.
    pub cpu_percent_limit: f64,
}

impl Default for DeveloperModeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            capture_next_start: None,
            cpu_percent_limit: 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn developer_mode_is_off_until_someone_turns_it_on() {
        let settings: crate::Settings = toml::from_str("").unwrap();
        assert_eq!(settings.developer_mode, DeveloperModeConfig::default());
        assert!(!settings.developer_mode.enabled);

        let settings: crate::Settings = toml::from_str(
            "[developer_mode]\nenabled = true\ncapture_next_start = \"event_loop\"\n",
        )
        .unwrap();
        assert!(settings.developer_mode.enabled);
        assert_eq!(
            settings.developer_mode.capture_next_start,
            Some(DeveloperCaptureScope::EventLoop)
        );
    }
}
