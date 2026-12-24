//! How the Work history is taken in (Issue #8150), persisted under
//! `[work_history]` in `~/.gwt/config.toml`.
//!
//! Read at each pass, so an edit takes effect without a restart.

use serde::{Deserialize, Serialize};

/// The engine that folds Work events into the Works projection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkHistoryEngine {
    /// Take in what was added and fold only the Works it concerns.
    #[default]
    Incremental,
    /// The engine before it: every Work again for one new event, and every
    /// source again when one vanishes.
    Full,
}

/// `[work_history]` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkHistoryConfig {
    pub engine: WorkHistoryEngine,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_defaults_to_incremental_and_can_be_set_back() {
        let settings: crate::Settings = toml::from_str("").unwrap();
        assert_eq!(settings.work_history.engine, WorkHistoryEngine::Incremental);

        let settings: crate::Settings =
            toml::from_str("[work_history]\nengine = \"full\"\n").unwrap();
        assert_eq!(settings.work_history.engine, WorkHistoryEngine::Full);
    }
}
