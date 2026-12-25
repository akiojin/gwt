//! First-run setup commits the complete team as one roster generation.
use super::*;
use crate::agent_names::{AgentTraits, PresetKind, Proficiency, TraitReasoningLevel};
use crate::first_run_setup::SetupCrew;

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
    if roster.members.len() == 1 {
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

/// Create the Project Manager and the agents a person set up on a new machine,
/// as one roster generation. A machine that already has any of them keeps
/// what it has: the settings change those one by one. Pressing Start twice
/// changes nothing.
pub(crate) fn initialize_crew(crew: &SetupCrew, tool: &str) -> io::Result<()> {
    ensure_active(None)?;
    let _guard = lock()?;
    let mut registry = load()?
        .filter(|registry| registry.phase == RegistryPhase::Active)
        .ok_or_else(|| invalid("The Agent roster is unavailable"))?;
    confirm_durable()?;
    let roster = registry.roster.get_or_insert_with(|| AgentRoster {
        schema_version: 3,
        revision: 0,
        members: Vec::new(),
    });
    if !roster.members.is_empty() {
        let same = roster
            .members
            .iter()
            .map(|member| member.name.as_str())
            .eq(crew.everyone().map(|agent| agent.name.as_str()));
        return if same {
            Ok(())
        } else {
            Err(invalid(
                "The Project Manager and the agents have already been created. Change them in Settings.",
            ))
        };
    }
    for (index, agent) in crew.everyone().enumerate() {
        roster
            .add(&history_path(), Some(tool.to_owned()), Some(&agent.name))
            .map_err(invalid)?;
        let member = roster.members.last_mut().expect("member added");
        member.avatar = agent.avatar.clone();
        member.traits = AgentTraits {
            speed: agent.speed,
            personality: agent.personality.clone(),
            ..Default::default()
        };
        if index == 0 {
            member.pm_eligible = true;
            member.traits.dedicated_pm = true;
            member.traits.proficiency = Some(Proficiency::Level3);
            member.traits.reasoning_level = Some(TraitReasoningLevel::High);
        }
    }
    commit_pm_identity(&mut registry)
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
    add_dedicated_pm(roster, tool, Some(name))?;
    commit_pm_identity(&mut registry)
}
