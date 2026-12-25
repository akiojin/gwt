//! Working on one repository with other people, persisted under `[team]` in
//! `~/.gwt/config.toml`.

use serde::{Deserialize, Serialize};

/// `[team]` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TeamConfig {
    /// Write the state, tool, branch and PR of running work into the claim
    /// comment of its Issue. Off by default: whoever can read the repository
    /// can read that comment. Reading what others wrote needs no setting.
    pub share_progress: bool,
}

#[cfg(test)]
mod tests {
    #[test]
    fn progress_stays_here_until_it_is_switched_on() {
        let shares = |text: &str| {
            let settings: crate::Settings = toml::from_str(text).expect("settings");
            settings.team.share_progress
        };
        assert!(!shares(""));
        assert!(!shares("[team]\n"));
        assert!(shares("[team]\nshare_progress = true\n"));
    }
}
