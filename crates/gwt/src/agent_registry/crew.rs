//! Changes to the crew after the setup. A person changes only a name, an icon,
//! a speed and a personality; everything else saved about a member stays.
use super::*;
use crate::first_run_setup::CrewChange;

impl SessionMemberSnapshot {
    /// The Issues `member_id` has now, over every project.
    pub fn issues_of(&self, member_id: &str) -> Vec<u64> {
        let mut issues: Vec<u64> = self
            .registry
            .iter()
            .flat_map(|registry| registry.project_assignments.values())
            .filter_map(|assignments| assignments.get(member_id)?.issue_number)
            .collect();
        issues.sort_unstable();
        issues
    }
}

/// Apply one change as one roster generation.
pub(crate) fn change_crew(change: CrewChange) -> io::Result<()> {
    ensure_active(None)?;
    let _guard = lock()?;
    let mut registry = load()?
        .filter(|registry| registry.phase == RegistryPhase::Active)
        .ok_or_else(|| invalid("The Agent roster is unavailable"))?;
    confirm_durable()?;
    let mut roster = registry
        .roster
        .clone()
        .filter(|roster| !roster.members.is_empty())
        .ok_or_else(|| invalid("Finish the setup first."))?;
    match change {
        CrewChange::Save { member_id, agent } => {
            let agent = agent.checked().map_err(invalid)?;
            let id = match member_id {
                Some(id) => {
                    // The same rules as a rename anywhere else.
                    crate::agent_names::apply_roster_action(
                        &mut roster,
                        &history_path(),
                        "",
                        AgentRosterAction::Rename {
                            member_id: id.clone(),
                            name: agent.name,
                        },
                    )?;
                    id
                }
                None => {
                    // Every member starts with the tool the others have; gwt
                    // chooses the environment when work begins.
                    let tool = roster.members[0].agent_id.clone();
                    roster
                        .add(&history_path(), tool, Some(&agent.name))
                        .map_err(invalid)?;
                    roster
                        .members
                        .last()
                        .expect("added")
                        .agent_member_id
                        .clone()
                }
            };
            let member = roster
                .members
                .iter_mut()
                .find(|member| member.agent_member_id == id)
                .expect("saved member");
            member.avatar = agent.avatar;
            member.traits.speed = agent.speed;
            member.traits.personality = agent.personality;
        }
        CrewChange::Remove { member_id } => {
            let member = roster
                .members
                .iter()
                .find(|member| {
                    member.agent_member_id == member_id && member.only_projects.is_empty()
                })
                .ok_or_else(|| invalid("This agent has already been removed."))?;
            if member.traits.dedicated_pm {
                return Err(invalid("The Project Manager cannot be removed."));
            }
            if roster
                .members
                .iter()
                .filter(|member| !member.traits.dedicated_pm && member.only_projects.is_empty())
                .count()
                < 2
            {
                return Err(invalid("Keep at least one agent."));
            }
            if registry
                .project_assignments
                .values()
                .any(|assignments| assignments.contains_key(&member_id))
            {
                return Err(invalid(format!(
                    "{} is working now. Remove this agent when the work is done.",
                    member.name
                )));
            }
            removal_guard(&registry, member)?;
            for (source_key, source) in &registry.sources {
                let prefs = project(&registry, source_key, Some(&source.after_json))?;
                if is_replaceable_candidate(&registry, source_key, source, &prefs, member, "")? {
                    return Err(invalid(format!(
                        "Agent {} is an implementation candidate in project {source_key}; remove its candidate before deleting this member",
                        member.name
                    )));
                }
            }
            // A project that changed this agent keeps it as its own.
            let mut keep = BTreeSet::new();
            for (key, source) in &registry.sources {
                let crew = decode(Some(&source.after_json))?.project_crew;
                if crew.changed.contains_key(&member_id) && !crew.off.contains(&member_id) {
                    keep.insert(key.clone());
                }
            }
            if keep.is_empty() {
                roster
                    .members
                    .retain(|member| member.agent_member_id != member_id);
                registry.profiles.remove(&member_id);
            } else {
                for member in &mut roster.members {
                    if member.agent_member_id == member_id {
                        member.only_projects = std::mem::take(&mut keep);
                    }
                }
            }
            roster.validate().map_err(invalid)?;
        }
    }
    if registry.roster.as_ref() == Some(&roster) {
        return Ok(());
    }
    registry.roster = Some(roster);
    commit_pm_identity(&mut registry)
}
