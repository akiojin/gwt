//! First-run setup commits the complete team as one roster generation.
use super::*;
use crate::agent_names::{AgentTraits, PresetKind, Proficiency, TraitReasoningLevel};

pub(super) fn dedicated_member(registry: &Registry) -> Option<&AgentMember> {
    registry
        .roster
        .as_ref()?
        .members
        .iter()
        .find(|member| member.traits.dedicated_pm)
}

pub(super) fn add_dedicated_pm(
    roster: &mut AgentRoster,
    tool: &str,
    name: Option<&str>,
) -> io::Result<()> {
    if roster
        .members
        .iter()
        .any(|member| member.traits.dedicated_pm)
    {
        return Err(invalid("The Project Manager is already registered"));
    }
    roster
        .add(&history_path(), Some(tool.to_owned()), name)
        .map_err(invalid)?;
    roster.members.rotate_right(1);
    let pm = &mut roster.members[0];
    pm.pm_eligible = true;
    pm.traits = AgentTraits {
        dedicated_pm: true,
        proficiency: Some(Proficiency::Level3),
        reasoning_level: Some(TraitReasoningLevel::High),
        ..Default::default()
    };
    Ok(())
}

impl SessionMemberSnapshot {
    pub fn dedicated_pm(&self) -> Option<&AgentMember> {
        self.registry
            .as_ref()
            .filter(|registry| registry.phase == RegistryPhase::Active)
            .and_then(dedicated_member)
    }
}

/// Existing rosters keep their members. Only a fresh machine needs the four
/// implementation specialists. A repeated request never creates another PM.
pub(crate) fn initialize_setup_team(name: &str, tool: &str) -> io::Result<()> {
    ensure_active(None)?;
    let _guard = lock()?;
    let mut registry = load()?
        .filter(|registry| registry.phase == RegistryPhase::Active)
        .ok_or_else(|| invalid("The Agent roster is unavailable"))?;
    confirm_durable()?;
    if let Some(pm) = dedicated_member(&registry) {
        return if pm.name == name {
            Ok(())
        } else {
            Err(invalid(
                "The Project Manager has already been created. Reload setup.",
            ))
        };
    }
    let roster = registry.roster.get_or_insert_with(|| AgentRoster {
        schema_version: 3,
        revision: 0,
        members: Vec::new(),
    });
    let fresh = roster.members.is_empty();
    add_dedicated_pm(roster, tool, Some(name))?;
    if fresh {
        for kind in [
            PresetKind::Implementation,
            PresetKind::BugFix,
            PresetKind::Design,
            PresetKind::Verification,
        ] {
            roster
                .add(&history_path(), Some(tool.to_owned()), None)
                .map_err(invalid)?;
            roster.members.last_mut().expect("specialist added").traits = AgentTraits {
                preset_kind: Some(kind),
                proficiency: Some(Proficiency::Level3),
                reasoning_level: Some(if kind == PresetKind::Implementation {
                    TraitReasoningLevel::Standard
                } else {
                    TraitReasoningLevel::High
                }),
                ..Default::default()
            };
        }
    }
    commit_pm_identity(&mut registry)
}
