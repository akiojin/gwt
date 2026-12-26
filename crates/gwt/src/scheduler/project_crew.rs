//! What a project changed about this computer's agents in an earlier gwt.
//!
//! Agents are no longer registered (work-slots FR-001), so nothing here can be
//! changed any more. The record is kept as it was saved: how many tasks run is
//! one number for the computer, and the texts a person wrote can still be read.
use super::*;
use crate::agent_names::{present_nullable, AgentMember, AgentRoster, AgentTraits, TraitSpeed};

/// The traits a project changes for one agent. `None` follows the computer;
/// `Some(None)` is the project's own choice of no value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCrewMember {
    #[serde(
        default,
        deserialize_with = "present_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub speed: Option<Option<TraitSpeed>>,
    #[serde(
        default,
        deserialize_with = "present_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub personality: Option<Option<String>>,
}

/// A project's own changes to the agents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectCrew {
    /// Agents this project left out. They take work again.
    pub off: BTreeSet<String>,
    pub changed: BTreeMap<String, ProjectCrewMember>,
    /// A saved record this version cannot read, written back as it was.
    unreadable: Option<serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedProjectCrew {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    off: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    changed: BTreeMap<String, ProjectCrewMember>,
}

impl Serialize for ProjectCrew {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.unreadable {
            Some(saved) => saved.serialize(serializer),
            None => SavedProjectCrew {
                off: self.off.clone(),
                changed: self.changed.clone(),
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ProjectCrew {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let saved = serde_json::Value::deserialize(deserializer)?;
        Ok(match SavedProjectCrew::deserialize(&saved) {
            Ok(SavedProjectCrew { off, changed }) => Self {
                off,
                changed,
                unreadable: None,
            },
            Err(_) => Self {
                unreadable: Some(saved),
                ..Self::default()
            },
        })
    }
}

impl ProjectCrew {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Mark the places project `key` does not use: only those an earlier gwt
    /// made for other projects alone. What a project left out takes work again,
    /// since the number of tasks at once is the computer's (work-slots FR-004).
    pub(crate) fn mark(roster: &mut AgentRoster, key: &str) {
        for member in &mut roster.members {
            member.left_out = member.belongs_to_another_project(key);
        }
    }

    /// The traits `member` works with in this project.
    pub fn traits(&self, member: &AgentMember) -> AgentTraits {
        let mut traits = member.traits.clone();
        if let Some(changed) = self.changed.get(&member.agent_member_id) {
            if let Some(speed) = changed.speed {
                traits.speed = speed;
            }
            if let Some(personality) = &changed.personality {
                traits.personality.clone_from(personality);
            }
        }
        traits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, only: &[&str]) -> AgentMember {
        serde_json::from_value(serde_json::json!({
            "agent_member_id": id, "agent_id": "claude", "name": id, "enabled": true,
            "created_at": "2026-10-01T00:00:00Z", "only_projects": only,
            "traits": {"speed": "normal", "personality": "Shared."},
        }))
        .unwrap()
    }

    /// work-slots FR-004: no project runs fewer tasks because of agents it
    /// left out before the registration went away.
    #[test]
    fn agents_a_project_left_out_take_work_again() {
        let mut roster = AgentRoster {
            schema_version: 1,
            revision: 1,
            members: vec![
                member("ren", &[]),
                member("mio", &[]),
                member("sora", &["a"]),
                member("kai", &["b"]),
            ],
        };
        ProjectCrew::mark(&mut roster, "a");
        let works: Vec<_> = roster
            .members
            .iter()
            .filter(|member| member.implementation_eligible())
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(works, ["ren", "mio", "sora"]);
    }

    /// FR-019: what was saved stays, and the texts can still be read.
    #[test]
    fn a_saved_record_is_kept_and_its_texts_can_be_read() {
        let saved = serde_json::json!({
            "off": ["mio"],
            "changed": {"ren": {"speed": "fast"}, "mio": {"personality": "Careful."}},
        });
        let crew: ProjectCrew = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(
            crew.traits(&member("ren", &[])).speed,
            Some(TraitSpeed::Fast)
        );
        assert_eq!(
            crew.traits(&member("ren", &[])).personality.as_deref(),
            Some("Shared.")
        );
        assert_eq!(
            crew.traits(&member("mio", &[])).personality.as_deref(),
            Some("Careful.")
        );
        assert_eq!(serde_json::to_value(crew).unwrap(), saved);
    }

    /// A record from a newer gwt is used by nobody and kept.
    #[test]
    fn an_unreadable_record_is_kept() {
        let saved = serde_json::json!({"off": {"later": true}});
        let crew: ProjectCrew = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(crew.traits(&member("ren", &[])), member("ren", &[]).traits);
        assert_eq!(serde_json::to_value(crew).unwrap(), saved);
    }
}
