//! Issue #7731 (SPEC #7007 slice N-4): first-run setup.
//!
//! The setup on the Hub page covers the two things a machine needs before an
//! agent can work: a registered tool (an execution environment whose tool is
//! installed here) and the agent who serves as Project Manager.
//!
//! Whether the setup is still required is read from the machine's state, not
//! from a "has been shown" mark, so opening it again from Settings shows the
//! same screen with the current state.
//!
//! The dedicated Project Manager is part of the machine roster. The previous
//! designation file remains readable for existing installations.

use std::{fs, io, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    agent_names::{AgentAvatar, AgentMember, AgentTraits, TraitSpeed},
    agent_registry::SessionMemberSnapshot,
};

const SCHEMA_VERSION: u32 = 1;
/// Longest display name the setup accepts for a new agent.
pub const NAME_MAX_CHARS: usize = 40;

/// The agent designated as Project Manager on this machine.
///
/// `member_id` is absent while the agent has not joined the ledger yet: a new
/// agent is added under `name` when the first project reserves its PM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmDesignation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    pub name: String,
}

impl PmDesignation {
    /// Whether this designation names the ledger member `(member_id, name)`.
    pub fn names(&self, member_id: &str, name: &str) -> bool {
        match &self.member_id {
            Some(id) => id == member_id,
            None => same_name(&self.name, name),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    schema_version: u32,
    #[serde(default)]
    pm: Option<PmDesignation>,
}

/// A tool the machine has registered for agents to run with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupToolView {
    /// The execution environment's name, e.g. `Claude Code 1`.
    pub name: String,
    pub tool: String,
    pub installed: bool,
}

/// A registered member shown by setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupMemberView {
    pub member_id: String,
    pub name: String,
}

/// The Project Manager or an agent as the setup shows and creates it. This is
/// all a person decides about one: the model is chosen by gwt.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupAgent {
    pub name: String,
    #[serde(default, skip_serializing_if = "AgentAvatar::is_unset")]
    pub avatar: AgentAvatar,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<TraitSpeed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personality: Option<String>,
}

impl SetupAgent {
    /// Trim what the person wrote and refuse what cannot be saved.
    pub fn checked(self) -> Result<Self, String> {
        let name = self.name.trim().to_owned();
        if name.is_empty() {
            return Err("Enter a name for everyone.".into());
        }
        if name.chars().count() > NAME_MAX_CHARS {
            return Err(format!(
                "Use {NAME_MAX_CHARS} characters or fewer for a name."
            ));
        }
        let traits = AgentTraits {
            personality: self.personality,
            ..Default::default()
        }
        .normalized()?;
        Ok(Self {
            name,
            avatar: self.avatar.validated()?,
            speed: self.speed,
            personality: traits.personality,
        })
    }

    fn of(member: &AgentMember) -> Self {
        Self {
            name: member.name.clone(),
            avatar: member.avatar.clone(),
            speed: member.traits.speed,
            personality: member.traits.personality.clone(),
        }
    }
}

/// One change to the crew after the setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CrewChange {
    /// Save one member, or add an agent when `member_id` is absent.
    Save {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_id: Option<String>,
        agent: SetupAgent,
    },
    Remove {
        member_id: String,
    },
}

/// The Project Manager and the agents of this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupCrew {
    pub pm: SetupAgent,
    pub agents: Vec<SetupAgent>,
}

impl SetupCrew {
    /// The Project Manager first, then the agents in their order.
    pub fn everyone(&self) -> impl Iterator<Item = &SetupAgent> {
        std::iter::once(&self.pm).chain(&self.agents)
    }

    /// What a new machine starts with: a Project Manager and two agents, each
    /// with only a name.
    pub fn proposed() -> Option<Self> {
        let mut names = crate::agent_names::suggest(3).into_iter().map(named);
        Some(Self {
            pm: names.next()?,
            agents: names.collect(),
        })
    }

    /// Trim what the person wrote and refuse what cannot be saved.
    pub fn checked(self) -> Result<Self, String> {
        if self.agents.is_empty() {
            return Err("Keep at least one agent.".into());
        }
        let mut names = std::collections::HashSet::new();
        let mut check = |agent: SetupAgent| {
            let agent = agent.checked()?;
            if !names.insert(agent.name.to_lowercase()) {
                return Err(format!(
                    "{} is used twice. Give each a different name.",
                    agent.name
                ));
            }
            Ok(agent)
        };
        let pm = check(self.pm)?;
        let agents = self
            .agents
            .into_iter()
            .map(check)
            .collect::<Result<_, _>>()?;
        Ok(Self { pm, agents })
    }
}

fn named(name: String) -> SetupAgent {
    SetupAgent {
        name,
        ..Default::default()
    }
}

/// Everything the first-run setup screen shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirstRunSetupView {
    pub tools: Vec<SetupToolView>,
    pub members: Vec<SetupMemberView>,
    pub pm: Option<PmDesignation>,
    /// `true` while the machine cannot start work: no installed tool is
    /// registered, or it is a new machine — nobody in the ledger, no PM
    /// designated and no project known.
    pub needs_setup: bool,
    pub name_max_chars: usize,
    /// The setup in two steps, for a machine that uses the overall Project
    /// Manager. Without it the earlier setup stays as it was (FR-033).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crew: Option<SetupCrewView>,
}

/// Who works on this machine: the second step of the setup, and the page that
/// changes them later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupCrewView {
    pub pm: CrewMemberView,
    pub agents: Vec<CrewMemberView>,
    /// `false` while this is only a proposal: nobody exists and nothing runs
    /// until the person starts.
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrewMemberView {
    /// Absent in a proposal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    #[serde(flatten)]
    pub agent: SetupAgent,
    /// The Issues this member has now, over every project.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<u64>,
}

impl SetupCrewView {
    /// Who this machine has, or a proposal while it has nobody.
    pub fn read(snapshot: &SessionMemberSnapshot) -> Option<Self> {
        let members = snapshot.members();
        let Some(pm) = members.iter().find(|member| member.traits.dedicated_pm) else {
            // Members without a Project Manager are an earlier version's: the
            // Project Manager joins them by itself, so nothing is proposed.
            let proposed = |agent| CrewMemberView {
                member_id: None,
                agent,
                issues: Vec::new(),
            };
            return members
                .is_empty()
                .then(SetupCrew::proposed)?
                .map(|crew| Self {
                    pm: proposed(crew.pm),
                    agents: crew.agents.into_iter().map(proposed).collect(),
                    created: false,
                });
        };
        let view = |member: &AgentMember| CrewMemberView {
            member_id: Some(member.agent_member_id.clone()),
            agent: SetupAgent::of(member),
            issues: snapshot.issues_of(&member.agent_member_id),
        };
        Some(Self {
            pm: view(pm),
            agents: members
                .iter()
                .filter(|member| !member.traits.dedicated_pm && member.only_projects.is_empty())
                .map(view)
                .collect(),
            created: true,
        })
    }

    #[cfg(test)]
    fn crew(&self) -> SetupCrew {
        SetupCrew {
            pm: self.pm.agent.clone(),
            agents: self
                .agents
                .iter()
                .map(|member| member.agent.clone())
                .collect(),
        }
    }
}

/// Whether this is a new machine whose setup the person has not finished.
/// Until then no Project Manager starts by itself (FR-017).
pub fn waits_for_start() -> io::Result<bool> {
    Ok(SessionMemberSnapshot::load()?.members().is_empty() && load_designation()?.is_none())
}

fn same_name(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

/// Whether at least one registered tool is installed on this machine.
pub fn tool_registered(tools: &[SetupToolView]) -> bool {
    tools.iter().any(|tool| tool.installed)
}

/// `has_projects` says whether this machine already knows a project. A
/// machine that does is in use: it is never sent into the setup for its
/// ledger, only for a missing tool.
pub fn view(
    tools: Vec<SetupToolView>,
    members: Vec<SetupMemberView>,
    pm: Option<PmDesignation>,
    has_projects: bool,
) -> FirstRunSetupView {
    // A designation whose member has left the ledger no longer names anyone.
    let pm = pm.filter(|pm| {
        pm.member_id.is_none()
            || members
                .iter()
                .any(|member| pm.names(&member.member_id, &member.name))
    });
    let needs_setup =
        !tool_registered(&tools) || (members.is_empty() && pm.is_none() && !has_projects);
    FirstRunSetupView {
        tools,
        members,
        pm,
        needs_setup,
        name_max_chars: NAME_MAX_CHARS,
        crew: None,
    }
}

/// Apply one change to the crew of a machine that is in use.
pub fn change(change: CrewChange) -> Result<(), String> {
    crate::agent_registry::change_crew(change).map_err(|error| error.to_string())
}

/// Validate the dedicated PM name and use the first available tool to seed
/// the team. Only the roster writer can check for duplicate names safely.
pub fn initialize_team(tools: &[SetupToolView], name: &str) -> Result<(), String> {
    let tool = tools
        .iter()
        .find(|tool| tool.installed)
        .ok_or("Register a tool before choosing the Project Manager.")?;
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a name for the new agent.".into());
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(format!(
            "Use {NAME_MAX_CHARS} characters or fewer for the name."
        ));
    }
    crate::agent_registry::initialize_setup_team(name, &tool.tool)
        .map_err(|error| format!("Could not set up the team: {error}"))
}

/// Create the Project Manager and the agents of a new machine. Only the
/// roster writer can check for an existing one safely.
pub fn start(tools: &[SetupToolView], crew: SetupCrew) -> Result<(), String> {
    let tool = tools
        .iter()
        .find(|tool| tool.installed)
        .ok_or("Connect a tool before starting.")?;
    crate::agent_registry::initialize_crew(&crew.checked()?, &tool.tool)
        .map_err(|error| format!("Could not start: {error}"))
}

pub fn path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/first-run-setup.json")
}

/// Read this machine's designation. A machine without one reads as `None`.
pub fn load_designation() -> io::Result<Option<PmDesignation>> {
    let content = match fs::read_to_string(path()) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let stored: Stored = serde_json::from_str(&content)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if stored.schema_version > SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "first-run setup was saved by a newer gwt",
        ));
    }
    Ok(stored.pm)
}

pub fn save_designation(pm: &PmDesignation) -> io::Result<()> {
    let path = path();
    gwt_config::home::assert_test_path(&path);
    fs::create_dir_all(path.parent().expect("machine state parent"))?;
    let bytes = serde_json::to_vec_pretty(&Stored {
        schema_version: SCHEMA_VERSION,
        pm: Some(pm.clone()),
    })
    .map_err(io::Error::other)?;
    crate::issue_monitor::durable_atomic_write(&path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    fn tool(name: &str, installed: bool) -> SetupToolView {
        SetupToolView {
            name: name.into(),
            tool: "claude".into(),
            installed,
        }
    }

    fn member(id: &str, name: &str) -> SetupMemberView {
        SetupMemberView {
            member_id: id.into(),
            name: name.into(),
        }
    }

    /// AC-3: setup is required exactly while the tool pool or the ledger is
    /// not ready, and stops being required once both are.
    #[test]
    fn setup_is_needed_until_a_tool_is_registered_and_a_pm_is_known() {
        assert!(view(Vec::new(), Vec::new(), None, false).needs_setup);
        assert!(
            view(
                vec![tool("Claude Code 1", false)],
                vec![member("m1", "Aoi")],
                None,
                false,
            )
            .needs_setup
        );
        assert!(view(vec![tool("Claude Code 1", true)], Vec::new(), None, false).needs_setup);
        let designated = PmDesignation {
            member_id: None,
            name: "Aoi".into(),
        };
        assert!(
            !view(
                vec![tool("Claude Code 1", true)],
                Vec::new(),
                Some(designated),
                false,
            )
            .needs_setup
        );
        // A machine that already knows a project is in use: only a missing
        // tool sends it into setup.
        assert!(!view(vec![tool("Claude Code 1", true)], Vec::new(), None, true).needs_setup);
        assert!(view(vec![tool("Claude Code 1", false)], Vec::new(), None, true).needs_setup);
        // An existing installation is never sent back into setup.
        assert!(
            !view(
                vec![tool("Claude Code 1", true)],
                vec![member("m1", "Aoi")],
                None,
                false,
            )
            .needs_setup
        );
    }

    #[test]
    fn a_designation_of_a_removed_member_is_not_shown() {
        let gone = PmDesignation {
            member_id: Some("gone".into()),
            name: "Aoi".into(),
        };
        let shown = view(
            vec![tool("Claude Code 1", true)],
            vec![member("m1", "Ren")],
            Some(gone),
            false,
        );
        assert_eq!(shown.pm, None);
    }

    /// AC-4: without a registered tool the PM cannot be designated, and the
    /// refusal says why.
    #[test]
    fn designation_is_refused_without_a_registered_tool() {
        let refusal = initialize_team(&[tool("Claude Code 1", false)], "Aoi");
        assert_eq!(
            refusal,
            Err("Register a tool before choosing the Project Manager.".into())
        );
    }

    #[test]
    fn setup_accepts_a_new_name_but_never_reassigns_a_member() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let tools = [tool("Claude Code 1", true)];
        assert!(initialize_team(&tools, "   ").is_err());
        assert!(initialize_team(&tools, &"x".repeat(NAME_MAX_CHARS + 1)).is_err());
        initialize_team(&tools, "  Ren ").unwrap();
        initialize_team(&tools, "Ren").unwrap();
        let snapshot = crate::agent_registry::SessionMemberSnapshot::load().unwrap();
        let members = snapshot.registered_members();
        assert_eq!(members.len(), 5);
        assert_eq!(members[0].1, "Ren");
        assert!(initialize_team(&tools, &members[1].1).is_err());
    }

    fn crew(pm: &str, agents: &[&str]) -> SetupCrew {
        SetupCrew {
            pm: named(pm.into()),
            agents: agents.iter().map(|name| named((*name).into())).collect(),
        }
    }

    /// AC-010, AC-011: a new machine is offered two agents that are only
    /// names, and nothing exists until the person starts.
    #[test]
    fn a_new_machine_is_offered_two_agents_and_waits_for_start() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        assert!(waits_for_start().unwrap());
        let snapshot = SessionMemberSnapshot::load().unwrap();
        let offered = SetupCrewView::read(&snapshot).unwrap();
        assert!(!offered.created);
        assert_eq!(offered.agents.len(), 2);
        assert!(offered
            .crew()
            .everyone()
            .all(|agent| !agent.name.is_empty() && *agent == named(agent.name.clone())));
        assert!(SessionMemberSnapshot::load().unwrap().members().is_empty());

        let tools = [tool("Claude Code 1", true)];
        start(&tools, offered.crew()).unwrap();
        assert!(!waits_for_start().unwrap());
        let saved = SetupCrewView::read(&SessionMemberSnapshot::load().unwrap()).unwrap();
        assert!(saved.created);
        assert_eq!(saved.crew(), offered.crew());
    }

    #[test]
    fn everyone_keeps_what_the_person_gave_them() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let tools = [tool("Claude Code 1", true)];
        let mut wanted = crew(" Mio ", &["Ren"]);
        wanted.pm.personality = Some("  Short answers. ".into());
        wanted.agents[0].avatar.color = Some(3);
        wanted.agents[0].speed = Some(TraitSpeed::Fast);
        start(&tools, wanted).unwrap();
        let snapshot = SessionMemberSnapshot::load().unwrap();
        let [pm, agent] = snapshot.members() else {
            panic!("one Project Manager and one agent");
        };
        assert_eq!((pm.name.as_str(), agent.name.as_str()), ("Mio", "Ren"));
        assert_eq!(pm.traits.personality.as_deref(), Some("Short answers."));
        // The Project Manager always runs at the top level; an agent's level
        // belongs to each Issue.
        assert_eq!(
            pm.traits.proficiency,
            Some(crate::agent_names::Proficiency::Level3)
        );
        assert_eq!(agent.traits.proficiency, None);
        assert_eq!(agent.traits.preset_kind, None);
        assert_eq!(agent.avatar.color, Some(3));
        assert_eq!(agent.traits.speed, Some(TraitSpeed::Fast));

        // Start pressed twice changes nothing; another crew is refused.
        start(&tools, crew("Mio", &["Ren"])).unwrap();
        assert!(start(&tools, crew("Mio", &["Ren", "Sora"])).is_err());
        assert_eq!(SessionMemberSnapshot::load().unwrap().members().len(), 2);
    }

    #[test]
    fn a_crew_that_cannot_work_is_refused_before_anything_is_saved() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let tools = [tool("Claude Code 1", true)];
        assert!(start(&[tool("Claude Code 1", false)], crew("Mio", &["Ren"])).is_err());
        for refused in [
            crew("Mio", &[]),
            crew("Mio", &["mio"]),
            crew("", &["Ren"]),
            crew(&"x".repeat(NAME_MAX_CHARS + 1), &["Ren"]),
        ] {
            assert!(start(&tools, refused).is_err());
        }
        let mut colored = crew("Mio", &["Ren"]);
        colored.pm.avatar.color = Some(9);
        assert!(start(&tools, colored).is_err());
        assert!(waits_for_start().unwrap());
    }

    fn save(member_id: Option<&str>, agent: SetupAgent) -> io::Result<()> {
        crate::agent_registry::change_crew(CrewChange::Save {
            member_id: member_id.map(str::to_owned),
            agent,
        })
    }

    #[test]
    fn a_member_changes_without_losing_what_the_page_does_not_show() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        start(&[tool("Claude Code 1", true)], crew("Mio", &["Ren"])).unwrap();
        let read = || SetupCrewView::read(&SessionMemberSnapshot::load().unwrap()).unwrap();
        let before = read();
        let (pm, ren) = (&before.pm.member_id, &before.agents[0].member_id);

        let mut wanted = named(" Mika ".into());
        wanted.avatar.color = Some(2);
        wanted.personality = Some("Short answers.".into());
        save(pm.as_deref(), wanted).unwrap();
        save(None, named("Sora".into())).unwrap();
        let after = read();
        assert_eq!(
            (after.pm.agent.name.as_str(), &after.pm.member_id),
            ("Mika", pm)
        );
        assert_eq!(after.pm.agent.avatar.color, Some(2));
        assert_eq!(after.agents.len(), 2);
        // The Project Manager stays the Project Manager at the top level.
        let snapshot = SessionMemberSnapshot::load().unwrap();
        let traits = &snapshot.dedicated_pm().unwrap().traits;
        assert_eq!(
            traits.proficiency,
            Some(crate::agent_names::Proficiency::Level3)
        );
        assert!(traits.personality.is_some());

        for refused in ["", "sora", &"x".repeat(NAME_MAX_CHARS + 1)] {
            assert!(save(ren.as_deref(), named(refused.into())).is_err());
        }
        assert!(save(Some("gone"), named("Kai".into())).is_err());
        assert_eq!(read(), after);
    }

    #[test]
    fn an_agent_can_leave_but_the_last_one_and_the_project_manager_stay() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        start(
            &[tool("Claude Code 1", true)],
            crew("Mio", &["Ren", "Sora"]),
        )
        .unwrap();
        let read = || SetupCrewView::read(&SessionMemberSnapshot::load().unwrap()).unwrap();
        let remove = |member: &CrewMemberView| {
            crate::agent_registry::change_crew(CrewChange::Remove {
                member_id: member.member_id.clone().unwrap(),
            })
        };
        let team = read();
        assert!(remove(&team.pm).is_err());
        remove(&team.agents[0]).unwrap();
        assert!(remove(&team.agents[0]).is_err());
        assert_eq!(read().agents, team.agents[1..]);
        assert!(remove(&team.agents[1]).is_err());
    }

    #[test]
    fn the_designation_round_trips_through_machine_state() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        assert_eq!(load_designation().unwrap(), None);
        let pm = PmDesignation {
            member_id: None,
            name: "Aoi".into(),
        };
        save_designation(&pm).unwrap();
        assert_eq!(load_designation().unwrap(), Some(pm));

        fs::write(path(), br#"{"schema_version":99}"#).unwrap();
        assert_eq!(
            load_designation().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
