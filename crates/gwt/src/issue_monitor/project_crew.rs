//! What one project changes about this computer's agents
//! (settings-and-profiles FR-035).
//!
//! The agents, their names and their icons belong to the computer. A project
//! keeps only its own differences here, so an agent it did not change follows
//! the computer. An agent of some projects alone is a computer agent that names
//! them ([`AgentMember::only_projects`]); every other project leaves it out.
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
    /// Agents this project leaves out.
    pub off: BTreeSet<String>,
    pub changed: BTreeMap<String, ProjectCrewMember>,
    /// A saved record this version cannot read. The project then uses this
    /// computer's agents, and the record is written back as it was.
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

/// One change a person makes to the agents of one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectCrewChange {
    /// Leave an agent out of this project. Work it has now is finished.
    Off { member_id: String },
    /// Use a left-out agent again.
    On { member_id: String },
    /// Take the computer's speed and personality again.
    Reset { member_id: String },
    /// Use this computer's agents as they are. Agents of this project alone
    /// are left out, not deleted.
    ResetAll,
    Change {
        member_id: String,
        speed: Option<TraitSpeed>,
        personality: Option<String>,
    },
    /// Save an agent of this project alone, or add one without `member_id`.
    Save {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        agent: crate::first_run_setup::SetupAgent,
    },
}

/// A project's changes as the settings screen reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCrewView {
    pub off: Vec<String>,
    pub changed: BTreeMap<String, ProjectCrewMember>,
    pub own: Vec<String>,
    /// The saved changes cannot be read, so none is used and none is saved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
}

impl ProjectCrew {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Mark the agents project `key` does not use. When agents were removed
    /// from the computer and none would be left, the shared ones are used.
    pub(crate) fn mark(&self, roster: &mut AgentRoster, key: &str) {
        for member in &mut roster.members {
            member.left_out = member.belongs_to_another_project(key)
                || self.off.contains(&member.agent_member_id);
        }
        if !roster.members.iter().any(in_use) {
            for member in &mut roster.members {
                member.left_out = !member.only_projects.is_empty();
            }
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

    pub fn view(&self, roster: &AgentRoster, key: &str) -> ProjectCrewView {
        let ids = |keep: &dyn Fn(&AgentMember) -> bool| {
            roster
                .members
                .iter()
                .filter(|member| !member.belongs_to_another_project(key) && keep(member))
                .map(|member| member.agent_member_id.clone())
                .collect::<Vec<_>>()
        };
        let known = ids(&|_| true);
        ProjectCrewView {
            off: ids(&|member| member.left_out),
            changed: self
                .changed
                .iter()
                .filter(|(id, _)| known.contains(id))
                .map(|(id, change)| (id.clone(), change.clone()))
                .collect(),
            own: ids(&|member| !member.only_projects.is_empty()),
            unreadable: self.unreadable.is_some(),
        }
    }

    /// Apply one change. `history` is where names already used are kept.
    fn apply(
        &mut self,
        roster: &mut AgentRoster,
        key: &str,
        history: &Path,
        change: ProjectCrewChange,
    ) -> io::Result<()> {
        if self.unreadable.is_some() {
            return Err(io::Error::other(
                "This project's own changes to the agents cannot be read, so nothing was changed.",
            ));
        }
        let find = |roster: &AgentRoster, id: &str| {
            roster
                .members
                .iter()
                .find(|member| {
                    member.agent_member_id == id
                        && !member.holds_pm_role()
                        && !member.belongs_to_another_project(key)
                })
                .cloned()
                .ok_or_else(|| io::Error::other("This agent has already been removed."))
        };
        match change {
            ProjectCrewChange::Off { member_id } => {
                if !find(roster, &member_id)?.left_out {
                    if roster
                        .members
                        .iter()
                        .filter(|member| in_use(member))
                        .count()
                        < 2
                    {
                        return Err(io::Error::other("Keep at least one agent."));
                    }
                    // Save what is left out now, also when `mark` had to fall back.
                    self.off = roster
                        .members
                        .iter()
                        .filter(|member| member.left_out && !member.belongs_to_another_project(key))
                        .map(|member| member.agent_member_id.clone())
                        .collect();
                    self.off.insert(member_id);
                }
            }
            ProjectCrewChange::On { member_id } => {
                find(roster, &member_id)?;
                self.off.remove(&member_id);
            }
            ProjectCrewChange::Reset { member_id } => {
                self.changed.remove(&member_id);
            }
            ProjectCrewChange::ResetAll => {
                self.changed.clear();
                self.off = roster
                    .members
                    .iter()
                    .filter(|member| member.only_projects.contains(key))
                    .map(|member| member.agent_member_id.clone())
                    .collect();
            }
            ProjectCrewChange::Change {
                member_id,
                speed,
                personality,
            } => {
                let member = find(roster, &member_id)?;
                if !member.only_projects.is_empty() {
                    return Err(io::Error::other(
                        "This agent is for this project only. Edit the agent instead.",
                    ));
                }
                let chosen = AgentTraits {
                    personality,
                    ..Default::default()
                }
                .normalized()
                .map_err(io::Error::other)?;
                // Only a difference is kept, so the rest follows the computer.
                let change = ProjectCrewMember {
                    speed: (speed != member.traits.speed).then_some(speed),
                    personality: (chosen.personality != member.traits.personality)
                        .then_some(chosen.personality),
                };
                if change == ProjectCrewMember::default() {
                    self.changed.remove(&member_id);
                } else {
                    self.changed.insert(member_id, change);
                }
            }
            ProjectCrewChange::Save { member_id, agent } => {
                let agent = agent.checked().map_err(io::Error::other)?;
                let id = match member_id {
                    Some(id) => {
                        if find(roster, &id)?.only_projects.is_empty() {
                            return Err(io::Error::other(
                                "The name and icon of this agent are the same in every project.",
                            ));
                        }
                        crate::agent_names::apply_roster_action(
                            roster,
                            history,
                            "",
                            crate::agent_names::AgentRosterAction::Rename {
                                member_id: id.clone(),
                                name: agent.name,
                            },
                        )?;
                        id
                    }
                    None => {
                        let tool = roster
                            .members
                            .first()
                            .ok_or_else(|| io::Error::other("Finish the setup first."))?
                            .agent_id
                            .clone();
                        roster
                            .add(history, tool, Some(&agent.name))
                            .map_err(io::Error::other)?;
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
                member.only_projects.insert(key.into());
                member.avatar = agent.avatar;
                if member.only_projects.len() == 1 {
                    self.changed.remove(&id);
                    member.traits.speed = agent.speed;
                    member.traits.personality = agent.personality;
                } else {
                    // Another project keeps its own values for this agent.
                    self.changed.insert(
                        id,
                        ProjectCrewMember {
                            speed: Some(agent.speed),
                            personality: Some(agent.personality),
                        },
                    );
                }
            }
        }
        Ok(())
    }
}

fn in_use(member: &AgentMember) -> bool {
    !member.left_out && !member.holds_pm_role()
}

/// Save one change to the agents of the project at `root`.
pub fn change_project_crew(
    root: &Path,
    sessions_dir: &Path,
    change: ProjectCrewChange,
) -> Result<(), String> {
    // Reading first settles the project's registration as any change does.
    crate::agent_names::read_project_roster(root, sessions_dir)?;
    let key = gwt_core::paths::project_scope_hash(root).to_string();
    let path = issue_monitor_prefs_path_for_repo_path(root);
    let history = crate::agent_names::history_for_prefs(&path)?;
    try_mutate_issue_monitor_prefs(&path, |prefs| {
        let mut roster = prefs
            .agent_roster
            .take()
            .filter(|roster| !roster.members.is_empty())
            .ok_or_else(|| io::Error::other("Finish the setup first."))?;
        prefs
            .project_crew
            .apply(&mut roster, &key, &history, change)?;
        prefs.project_crew.mark(&mut roster, &key);
        prefs.agent_roster = Some(roster);
        Ok(())
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// The personality agent `member_id` works with in the project at `root`.
/// `None` when the agent is unknown or has none.
pub fn project_member_personality(root: &Path, member_id: &str) -> io::Result<Option<String>> {
    let changed = load_issue_monitor_prefs(&issue_monitor_prefs_path_for_repo_path(root))
        .ok()
        .and_then(|mut prefs| prefs.project_crew.changed.remove(member_id))
        .and_then(|change| change.personality);
    match changed {
        Some(personality) => Ok(personality),
        None => crate::agent_registry::member_personality(member_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_names::{mutate_project_roster, read_project_roster, AgentRosterAction};
    use crate::first_run_setup::SetupAgent;

    /// Two projects of one computer with a Project Manager and `Ren`, `Mio`.
    fn with_projects(test: impl FnOnce(&Path, &Path, &Path)) {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", temp.path());
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let [a, b] = ["a", "b"].map(|name| {
            let root = temp.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            root
        });
        let sessions = gwt_core::paths::gwt_sessions_dir();
        std::fs::create_dir_all(&sessions).unwrap();
        for root in [&a, &b] {
            save_issue_monitor_prefs(
                &issue_monitor_prefs_path_for_repo_path(root),
                &IssueMonitorPrefs::default(),
            )
            .unwrap();
        }
        let roster = read_project_roster(&a, &sessions).unwrap();
        for (member, name) in roster.members.iter().zip(["Ren"]) {
            let now = read_project_roster(&a, &sessions).unwrap();
            mutate_project_roster(
                &a,
                &sessions,
                AgentRosterAction::Rename {
                    member_id: member.agent_member_id.clone(),
                    name: name.into(),
                },
                Some(now.revision),
            )
            .unwrap();
        }
        let now = read_project_roster(&a, &sessions).unwrap();
        mutate_project_roster(
            &a,
            &sessions,
            AgentRosterAction::Add {
                agent_id: Some("claude".into()),
                name: Some("Mio".into()),
                pm_eligible: false,
                model: None,
                reasoning: None,
            },
            Some(now.revision),
        )
        .unwrap();
        read_project_roster(&b, &sessions).unwrap();
        test(&a, &b, &sessions);
    }

    fn prefs(root: &Path) -> IssueMonitorPrefs {
        load_issue_monitor_prefs(&issue_monitor_prefs_path_for_repo_path(root)).unwrap()
    }

    fn id(root: &Path, name: &str) -> String {
        let prefs = prefs(root);
        let member = prefs
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .find(|member| member.name == name);
        member
            .unwrap_or_else(|| panic!("{name}"))
            .agent_member_id
            .clone()
    }

    /// The agents that take work in the project.
    fn workers(root: &Path) -> Vec<String> {
        prefs(root)
            .agent_roster
            .unwrap()
            .members
            .into_iter()
            .filter(AgentMember::implementation_eligible)
            .map(|member| member.name)
            .collect()
    }

    fn view(root: &Path) -> ProjectCrewView {
        let prefs = prefs(root);
        prefs.project_crew.view(
            prefs.agent_roster.as_ref().unwrap(),
            gwt_core::paths::project_scope_hash(root).as_str(),
        )
    }

    #[test]
    fn an_agent_left_out_of_one_project_still_works_in_the_others() {
        with_projects(|a, b, sessions| {
            let all = workers(a);
            assert!(all.contains(&"Mio".to_string()), "{all:?}");
            let mio = id(a, "Mio");
            change_project_crew(
                a,
                sessions,
                ProjectCrewChange::Off {
                    member_id: mio.clone(),
                },
            )
            .unwrap();
            assert!(!workers(a).contains(&"Mio".to_string()));
            assert_eq!(workers(b), all);
            assert_eq!(view(a).off, std::slice::from_ref(&mio));
            // Nothing else rewrites the choice or adds an agent for it.
            let read = read_project_roster(a, sessions).unwrap();
            assert_eq!(read.members.len(), all.len());
            assert_eq!(view(a).off, std::slice::from_ref(&mio));

            change_project_crew(a, sessions, ProjectCrewChange::On { member_id: mio }).unwrap();
            assert_eq!(workers(a), all);
            assert_eq!(view(a), ProjectCrewView::default());
        });
    }

    #[test]
    fn a_project_always_keeps_one_agent() {
        with_projects(|a, _, sessions| {
            let names = workers(a);
            let off = |name: &str| {
                change_project_crew(
                    a,
                    sessions,
                    ProjectCrewChange::Off {
                        member_id: id(a, name),
                    },
                )
            };
            for name in &names[1..] {
                off(name).unwrap();
            }
            assert_eq!(off(&names[0]).unwrap_err(), "Keep at least one agent.");
            assert_eq!(workers(a), names[..1]);
            // The computer removes the last one this project used.
            let last = id(a, &names[0]);
            let mut roster = prefs(a).agent_roster.unwrap();
            let crew = prefs(a).project_crew;
            roster
                .members
                .retain(|member| member.agent_member_id != last);
            crew.mark(&mut roster, "a");
            assert!(roster.members.iter().any(in_use));
        });
    }

    #[test]
    fn changed_traits_apply_to_one_project_and_follow_the_computer_otherwise() {
        with_projects(|a, b, sessions| {
            let mio = id(a, "Mio");
            let change = |speed, personality: Option<&str>| {
                change_project_crew(
                    a,
                    sessions,
                    ProjectCrewChange::Change {
                        member_id: mio.clone(),
                        speed,
                        personality: personality.map(Into::into),
                    },
                )
                .unwrap()
            };
            change(Some(TraitSpeed::Fast), None);
            let traits = |root: &Path| {
                let prefs = prefs(root);
                let roster = prefs.agent_roster.as_ref().unwrap();
                let member = roster
                    .members
                    .iter()
                    .find(|member| member.agent_member_id == mio)
                    .unwrap();
                (prefs.project_crew.traits(member), member.traits.clone())
            };
            assert_eq!(traits(a).0.speed, Some(TraitSpeed::Fast));
            assert_eq!(traits(a).1.speed, None, "the computer's own value stays");
            assert_eq!(traits(b).0.speed, None);
            // What did not differ is not kept, so it follows the computer.
            assert_eq!(view(a).changed[&mio].personality, None);

            change(None, Some(" Keep it short. "));
            assert_eq!(view(a).changed[&mio].speed, None);
            assert_eq!(
                project_member_personality(a, &mio).unwrap().as_deref(),
                Some("Keep it short.")
            );
            assert_eq!(project_member_personality(b, &mio).unwrap(), None);
            let mut profile = IssueMonitorLaunchProfile::for_tool("claude");
            profile.agent_member_id = Some(mio.clone());
            change(Some(TraitSpeed::Fast), None);
            crate::agent_names::apply_member_traits(&prefs(a), &mut profile);
            assert!(profile.fast_mode);

            change(None, None);
            assert_eq!(view(a), ProjectCrewView::default());
        });
    }

    #[test]
    fn an_agent_of_one_project_is_unknown_to_the_others() {
        with_projects(|a, b, sessions| {
            let all = workers(a);
            let agent = SetupAgent {
                name: "Sora".into(),
                personality: Some("Careful.".into()),
                ..Default::default()
            };
            change_project_crew(
                a,
                sessions,
                ProjectCrewChange::Save {
                    member_id: None,
                    agent: agent.clone(),
                },
            )
            .unwrap();
            let sora = id(a, "Sora");
            assert!(workers(a).contains(&"Sora".to_string()));
            assert_eq!(workers(b), all);
            assert_eq!(view(a).own, std::slice::from_ref(&sora));
            assert_eq!(view(b), ProjectCrewView::default());
            // Another project cannot change it.
            assert!(change_project_crew(
                b,
                sessions,
                ProjectCrewChange::On {
                    member_id: sora.clone()
                }
            )
            .is_err());
            // Its name changes here; a shared agent's does not.
            let save = |member_id: &str, name: &str| {
                change_project_crew(
                    a,
                    sessions,
                    ProjectCrewChange::Save {
                        member_id: Some(member_id.into()),
                        agent: SetupAgent {
                            name: name.into(),
                            ..agent.clone()
                        },
                    },
                )
            };
            save(&sora, "Sora 2").unwrap();
            assert!(save(&id(a, "Mio"), "Other").is_err());

            // Resetting leaves it out and deletes nothing.
            change_project_crew(a, sessions, ProjectCrewChange::ResetAll).unwrap();
            assert_eq!(workers(a), all);
            assert_eq!(view(a).off, std::slice::from_ref(&sora));
            assert_eq!(id(a, "Sora 2"), sora);
        });
    }

    /// FR-025: an agent taken off the computer stays where it was changed.
    #[test]
    fn a_project_keeps_the_agent_it_changed_when_the_computer_removes_it() {
        with_projects(|a, b, sessions| {
            let mio = id(a, "Mio");
            change_project_crew(
                a,
                sessions,
                ProjectCrewChange::Change {
                    member_id: mio.clone(),
                    speed: Some(TraitSpeed::Fast),
                    personality: None,
                },
            )
            .unwrap();
            crate::agent_registry::change_crew(crate::first_run_setup::CrewChange::Remove {
                member_id: mio.clone(),
            })
            .unwrap();
            assert!(workers(a).contains(&"Mio".to_string()));
            assert!(!workers(b).contains(&"Mio".to_string()));
            assert_eq!(view(a).own, std::slice::from_ref(&mio));
            let prefs = prefs(a);
            let member = prefs
                .agent_roster
                .iter()
                .flat_map(|roster| &roster.members)
                .find(|member| member.agent_member_id == mio)
                .unwrap();
            assert_eq!(
                prefs.project_crew.traits(member).speed,
                Some(TraitSpeed::Fast)
            );
        });
    }

    /// AC-016: a record from a newer gwt is used by nobody and kept.
    #[test]
    fn an_unreadable_record_is_kept_and_the_computers_agents_are_used() {
        with_projects(|a, _, sessions| {
            let all = workers(a);
            let saved = serde_json::json!({"off": {"later": true}});
            let path = issue_monitor_prefs_path_for_repo_path(a);
            try_mutate_issue_monitor_prefs(&path, |prefs| {
                prefs.project_crew = serde_json::from_value(saved.clone()).unwrap();
                Ok(())
            })
            .unwrap();
            assert_eq!(workers(a), all);
            assert!(view(a).unreadable);
            assert!(change_project_crew(a, sessions, ProjectCrewChange::ResetAll).is_err());
            mutate_issue_monitor_prefs(&path, |prefs| prefs.allowed_labels = vec!["x".into()])
                .unwrap();
            assert_eq!(serde_json::to_value(prefs(a).project_crew).unwrap(), saved);
        });
    }
}
