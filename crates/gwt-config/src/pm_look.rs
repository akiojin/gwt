//! The name and icon a person gave the Project Manager (work-slots FR-002).

use serde::{Deserialize, Serialize};

/// One for the whole computer: the PM of each project shows it with the
/// project's name. It is only drawn, and stays on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PmLook {
    /// Empty shows the role, "Project Manager".
    pub name: String,
    pub icon: PmIcon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PmIcon {
    /// The first letter of the name, on one of gwt's colors or drawn plain.
    Initial {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<u8>,
    },
    /// One of gwt's own drawings.
    Drawing { id: String },
    /// The name of gwt's own copy of a picture.
    Picture { file: String },
}

impl Default for PmIcon {
    fn default() -> Self {
        Self::Initial { color: None }
    }
}
