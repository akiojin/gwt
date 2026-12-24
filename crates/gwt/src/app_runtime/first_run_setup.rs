//! Issue #7731 (SPEC #7007 slice N-4): the first-run setup, served on the Hub
//! connection. The rules live in `gwt::first_run_setup`; this reads the
//! machine's tools and ledger for them.

use super::*;
use gwt::first_run_setup::{self as setup, SetupMemberView, SetupToolView};
use gwt::project_inspection::{inspect, ProjectSource};
use gwt::setup_checks as checks;

impl AppRuntime {
    /// Answer with the setup view, after saving `save` when the screen sent a
    /// designation: `(member id, new name)`.
    pub(super) fn first_run_setup_events(
        &self,
        client_id: ClientId,
        save: Option<(Option<String>, Option<String>)>,
    ) -> Vec<OutboundEvent> {
        let installed = self.installed_tools();
        let has_projects = self.listed_tabs().next().is_some() || !self.recent_projects.is_empty();
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        match self.blocking_tasks.try_spawn(move || {
            let event = Self::first_run_setup_event(&installed, has_projects, save);
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                reply_to, event,
            )]));
        }) {
            Ok(_) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::FirstRunSetupError {
                    message: error.to_string(),
                },
            )],
        }
    }

    /// Answer with what this machine has and lacks, after saving `identity`
    /// (name, email address) for Git when the screen sent one.
    pub(super) fn setup_check_events(
        &self,
        client_id: ClientId,
        identity: Option<(String, String)>,
    ) -> Vec<OutboundEvent> {
        let refuse = |message: String| {
            vec![OutboundEvent::reply(
                client_id.clone(),
                BackendEvent::FirstRunSetupError { message },
            )]
        };
        let identity = match identity
            .map(|(name, email)| checks::GitIdentity::checked(&name, &email))
            .transpose()
        {
            Ok(identity) => identity,
            Err(reason) => return refuse(reason.to_owned()),
        };
        let config = match self.profile_config_path() {
            Ok(path) => path,
            Err(message) => return refuse(message),
        };
        let installed = self.installed_tools();
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        match self.blocking_tasks.try_spawn(move || {
            let event = Self::setup_checks_event(&installed, &config, identity.as_ref())
                .unwrap_or_else(|message| BackendEvent::FirstRunSetupError { message });
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                reply_to, event,
            )]));
        }) {
            Ok(_) => Vec::new(),
            Err(error) => refuse(error.to_string()),
        }
    }

    /// Read a project the person is about to open. Nothing changes.
    pub(super) fn project_inspection_events(
        &self,
        client_id: ClientId,
        request_id: String,
        repository: Option<String>,
        path: Option<String>,
    ) -> Vec<OutboundEvent> {
        let answer = |request_id: String, result: Result<_, String>| {
            let (inspection, error) = match result {
                Ok(inspection) => (Some(Box::new(inspection)), None),
                Err(message) => (None, Some(message)),
            };
            BackendEvent::ProjectInspected {
                request_id,
                inspection,
                error,
            }
        };
        let config = self.profile_config_path();
        let proxy = self.proxy.clone();
        let (reply_to, id) = (client_id.clone(), request_id.clone());
        match self.blocking_tasks.try_spawn(move || {
            let result = ProjectSource::from_request(repository, path).and_then(|source| {
                let home = gwt_config::home::user_home()
                    .ok_or("Could not find your home folder. Check the HOME setting.")?;
                inspect(&source, &checks::host_probe(&config?, &home)?)
            });
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                reply_to,
                answer(id, result),
            )]));
        }) {
            Ok(_) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                client_id,
                answer(request_id, Err(error.to_string())),
            )],
        }
    }

    fn setup_checks_event(
        installed: &[String],
        config: &Path,
        identity: Option<&checks::GitIdentity>,
    ) -> Result<BackendEvent, String> {
        let home = gwt_config::home::user_home()
            .ok_or("Could not find your home folder. Check the HOME setting, then try again.")?;
        let probe = checks::host_probe(config, &home)?;
        if let Some(identity) = identity {
            identity.save(probe.as_ref())?;
        }
        let mut found = checks::run(&checks::SETUP_TOOLS, probe);
        // Any other tool counts once it is signed in. One that is not has no
        // row: the setup only offers the tools in SETUP_TOOLS.
        for agent in installed
            .iter()
            .filter_map(|id| gwt_agent::resolve_agent_id(id))
            .filter(|agent| !checks::SETUP_TOOLS.contains(&agent.command()))
        {
            let tool = agent.command();
            if let Some(sign_in) = gwt::account_homes::sign_in_state(tool, None) {
                found.push(checks::SetupCheck::signed_in(tool, sign_in.identity));
            }
        }
        Ok(BackendEvent::SetupChecks {
            can_continue: checks::can_continue(&found),
            checks: found,
        })
    }

    fn first_run_setup_event(
        installed: &[String],
        has_projects: bool,
        save: Option<(Option<String>, Option<String>)>,
    ) -> BackendEvent {
        match Self::first_run_setup_view(installed, has_projects, save) {
            Ok(view) => BackendEvent::FirstRunSetup {
                view: Box::new(view),
            },
            Err(message) => BackendEvent::FirstRunSetupError { message },
        }
    }

    fn first_run_setup_view(
        installed: &[String],
        has_projects: bool,
        save: Option<(Option<String>, Option<String>)>,
    ) -> Result<setup::FirstRunSetupView, String> {
        let store = if save.is_some() {
            gwt::execution_environments::load()
        } else {
            gwt::execution_environments::adopt_signed_in_accounts()
        }
        .map_err(|error| format!("Could not read the registered tools: {error}"))?;
        let mut tools: Vec<SetupToolView> = store
            .environments
            .iter()
            .map(|environment| SetupToolView {
                name: environment.name.clone(),
                tool: environment.via_tool.clone(),
                installed: gwt_agent::resolve_agent_id(&environment.via_tool).is_some_and(
                    |agent| {
                        installed
                            .iter()
                            .any(|id| gwt_agent::resolve_agent_id(id).as_ref() == Some(&agent))
                    },
                ),
            })
            .collect();
        // An installed CLI can finish setup and open its native sign-in on
        // launch. It does not acquire an account row until it signs in.
        for agent in installed
            .iter()
            .filter_map(|id| gwt_agent::resolve_agent_id(id))
        {
            let tool = agent.command();
            if gwt::execution_environments::carries_own_account(tool)
                && !tools.iter().any(|entry| entry.tool == tool)
            {
                tools.push(SetupToolView {
                    name: agent.display_name().to_owned(),
                    tool: tool.to_owned(),
                    installed: true,
                });
            }
        }
        if let Some(request) = save {
            let (None, Some(name)) = request else {
                return Err("The Project Manager has a dedicated role.".into());
            };
            setup::initialize_team(&tools, &name)?;
        }
        let snapshot = gwt::agent_registry::SessionMemberSnapshot::load()
            .map_err(|error| format!("Could not read the agent ledger: {error}"))?;
        let members: Vec<SetupMemberView> = snapshot
            .registered_members()
            .into_iter()
            .map(|(member_id, name)| SetupMemberView { member_id, name })
            .collect();
        let pm = snapshot.dedicated_pm().map(|member| setup::PmDesignation {
            member_id: Some(member.agent_member_id.clone()),
            name: member.name.clone(),
        });
        Ok(setup::view(tools, members, pm, has_projects))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_setup_seeds_a_dedicated_pm_and_four_specialists_once() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let tools = ["codex".to_string()];
        let saved =
            AppRuntime::first_run_setup_view(&tools, false, Some((None, Some("Aoi".into()))))
                .unwrap();
        assert_eq!(saved.members.len(), 5);
        let pm = saved.pm.unwrap();
        assert_eq!(pm.member_id.as_ref(), Some(&saved.members[0].member_id));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        assert_eq!(roster.implementation_enabled_count(), 4);
        let rows = serde_json::to_value(&roster.members).unwrap();
        assert_eq!(rows[0]["traits"]["dedicated_pm"], true);
        assert_eq!(rows[0]["traits"]["reasoning_level"], "high");
        for (index, kind) in ["implementation", "bug_fix", "design", "verification"]
            .iter()
            .enumerate()
        {
            let traits = &rows[index + 1]["traits"];
            assert_eq!(traits["preset_kind"], *kind);
            assert_eq!(
                traits["reasoning_level"],
                if index == 0 { "standard" } else { "high" }
            );
        }
        assert!(rows
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["traits"]["proficiency"] == "level_3"));
        let pm_id = pm.member_id.unwrap();
        for action in [
            gwt::agent_names::AgentRosterAction::Remove {
                member_id: pm_id.clone(),
            },
            gwt::agent_names::AgentRosterAction::Move {
                member_id: pm_id,
                direction: gwt::agent_names::RosterMoveDirection::Down,
            },
            gwt::agent_names::AgentRosterAction::SelectPm {
                member_id: saved.members[1].member_id.clone(),
            },
        ] {
            assert!(gwt::agent_names::mutate_project_roster(
                &root,
                &sessions,
                action,
                Some(roster.revision)
            )
            .is_err());
        }
        let reopened = AppRuntime::first_run_setup_view(&tools, true, None).unwrap();
        assert_eq!(reopened.members, saved.members);
        assert!(AppRuntime::first_run_setup_view(
            &tools,
            true,
            Some((Some(saved.members[1].member_id.clone()), None)),
        )
        .is_err());
    }
}
