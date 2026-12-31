//! Issue #7731 (SPEC #7007 slice N-4): the first-run setup, served on the Hub
//! connection. The rules live in `gwt::first_run_setup`; this reads the
//! machine's tools and ledger for them.

use super::*;
use gwt::first_run_setup::{self as setup, SetupMemberView, SetupToolView};
use gwt::project_inspection::{inspect, ProjectSource};
use gwt::setup_checks as checks;

/// What the setup screen asked to save.
pub(super) enum SetupSave {
    /// The earlier setup: `(member id, new name)`.
    ProjectManager(Option<String>, Option<String>),
    /// The setup in two steps: everyone at once.
    Crew(Box<setup::SetupCrew>),
}

/// A folder goes under Git before it is read, also on GitHub under this name.
pub(super) struct PutUnderGit {
    pub(super) github_name: Option<String>,
}

/// Making the first record of a large folder and sending it takes longer than
/// a check.
const PUT_UNDER_GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

impl AppRuntime {
    /// Answer with the setup view, after saving `save` when the screen sent
    /// one.
    pub(super) fn first_run_setup_events(
        &self,
        client_id: ClientId,
        save: Option<SetupSave>,
    ) -> Vec<OutboundEvent> {
        let installed = self.installed_tools();
        let has_projects = self.knows_a_project();
        let starting = matches!(save, Some(SetupSave::Crew(_)));
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        match self.blocking_tasks.try_spawn(move || {
            let event = Self::first_run_setup_event(&installed, has_projects, save);
            if starting && matches!(event, BackendEvent::FirstRunSetup { .. }) {
                super::overall_pm::send_observation(&proxy);
            }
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

    /// The project used last that is in some folder.
    pub(super) fn last_used_project(&self) -> Option<PathBuf> {
        self.recent_projects
            .iter()
            .map(|project| &project.path)
            .find(|path| path.parent().is_some())
            .cloned()
    }

    /// Whether the person has used a project on this machine.
    pub(super) fn knows_a_project(&self) -> bool {
        self.listed_tabs().next().is_some() || !self.recent_projects.is_empty()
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
        let cache = self.launch_wizard_cache.clone();
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        match self.blocking_tasks.try_spawn(move || {
            // A tool can have been installed in a terminal since gwt started,
            // and Start takes only what gwt knows to be there.
            cache.detect_agents_again();
            let installed = super::execution_environments::installed_tools(&cache);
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

    /// Read a project the person is about to open. Nothing changes, except that
    /// a folder they chose to put under Git goes under it first.
    pub(super) fn project_inspection_events(
        &self,
        client_id: ClientId,
        request_id: String,
        repository: Option<String>,
        path: Option<String>,
        base_branch: Option<String>,
        put_under_git: Option<PutUnderGit>,
    ) -> Vec<OutboundEvent> {
        let last_used = self.last_used_project();
        let name = repository
            .as_deref()
            .and_then(|repository| repository.rsplit('/').next())
            .map(str::to_owned);
        // Where the project would be put, and whether its name is taken there.
        let place = move || {
            let parent = gwt::machine_settings::projects_folder(
                &gwt_core::paths::gwt_config_path(),
                last_used.as_deref(),
                gwt_config::home::user_home().as_deref(),
            );
            let taken = name
                .zip(parent.as_ref())
                .is_some_and(|(name, parent)| !name.is_empty() && parent.join(name).exists());
            (parent.map(|path| gwt::home_path::shown(&path)), taken)
        };
        let answer = |request_id: String,
                      result: Result<_, String>,
                      (environments_chosen, runs, asks_trust): (bool, Option<bool>, bool),
                      (clone_parent, clone_exists): (Option<String>, bool)| {
            let (inspection, error) = match result {
                Ok(inspection) => (Some(Box::new(inspection)), None),
                Err(message) => (None, Some(message)),
            };
            BackendEvent::ProjectInspected {
                request_id,
                environments_chosen,
                runs,
                asks_trust,
                inspection,
                error,
                clone_parent,
                clone_exists,
            }
        };
        let config = self.profile_config_path();
        let proxy = self.proxy.clone();
        let (reply_to, id) = (client_id.clone(), request_id.clone());
        let (steps, steps_to, steps_id) = (proxy.clone(), client_id.clone(), request_id.clone());
        match self.blocking_tasks.try_spawn(move || {
            let result = ProjectSource::from_request(repository, path).and_then(|source| {
                let home = gwt_config::home::user_home()
                    .ok_or("Could not find your home folder. Check the HOME setting.")?;
                let config = config?;
                if let (Some(put), ProjectSource::Folder(folder)) = (&put_under_git, &source) {
                    let probe = checks::host_probe_within(&config, &home, PUT_UNDER_GIT_TIMEOUT)?;
                    gwt::first_record::start(folder, put.github_name.as_deref(), probe.as_ref())?;
                }
                let step = |step| {
                    steps.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                        steps_to.clone(),
                        BackendEvent::ProjectInspectionStep {
                            request_id: steps_id.clone(),
                            step,
                        },
                    )]));
                };
                inspect(
                    &source,
                    base_branch.as_deref(),
                    &checks::host_probe(&config, &home)?,
                    &step,
                )
                .map(|found| {
                    let prefs = prefs_path(&source);
                    let chosen = super::execution_environments::environments_chosen(&prefs);
                    let shape = found.folder.as_ref().map(|folder| folder.shape);
                    let asks_trust = asks_trust(&source, shape, &home);
                    (found, (chosen, runs(&prefs), asks_trust))
                })
            });
            let (result, chosen) = match result {
                Ok((found, chosen)) => (Ok(found), chosen),
                Err(message) => (Err(message), (false, None, false)),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                reply_to,
                answer(id, result, chosen, place()),
            )]));
        }) {
            Ok(_) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                client_id,
                answer(
                    request_id,
                    Err(error.to_string()),
                    (false, None, false),
                    (None, false),
                ),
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
        let known = checks::ThisMachine {
            installed: installed.to_vec(),
        };
        let found = checks::run(&checks::setup_tools(), probe, Arc::new(known));
        checks::settle_github_sign_in(&found);
        Ok(BackendEvent::SetupChecks {
            can_continue: checks::can_continue(&found, gwt::github_apps::settled_here()),
            checks: found,
        })
    }

    fn first_run_setup_event(
        installed: &[String],
        has_projects: bool,
        save: Option<SetupSave>,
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
        save: Option<SetupSave>,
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
        match save {
            None => {}
            Some(SetupSave::ProjectManager(None, Some(name))) => {
                setup::initialize_team(&tools, &name)?;
            }
            Some(SetupSave::ProjectManager(..)) => {
                return Err("The Project Manager has a dedicated role.".into());
            }
            Some(SetupSave::Crew(crew)) => setup::start(&tools, *crew)?,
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
        let crew = gwt::overall_pm::enabled()
            .then(|| setup::SetupCrewView::read(&snapshot))
            .flatten();
        Ok(setup::FirstRunSetupView {
            crew,
            ..setup::view(tools, members, pm, has_projects)
        })
    }
}

fn prefs_path(source: &ProjectSource) -> PathBuf {
    match source {
        ProjectSource::Github(repository) => gwt_core::paths::gwt_project_dir(
            &gwt_core::repo_hash::compute_repo_hash(&format!("https://github.com/{repository}")),
        )
        .join("project-state/issue-monitor.json"),
        ProjectSource::Folder(path) => gwt::scheduler_prefs_path_for_repo_path(path),
    }
}

/// first-run-setup FR-052: a project is asked about once, when gwt has no record
/// of it yet, and only once it is under Git. Whoever took their yes back is asked
/// again (agent-management FR-263).
fn asks_trust(
    source: &ProjectSource,
    shape: Option<gwt::project_inspection::FolderShape>,
    home: &std::path::Path,
) -> bool {
    if shape == Some(gwt::project_inspection::FolderShape::NoGit) {
        return false;
    }
    let prefs = prefs_path(source);
    match source {
        ProjectSource::Github(_) => {
            let store = prefs.ancestors().nth(2);
            !prefs.exists() && !store.is_some_and(|store| store.join("workspace.json").exists())
        }
        // The one that opens, also when a folder inside it was chosen.
        ProjectSource::Folder(folder) => {
            crate::resolve_project_target(folder).is_ok_and(|target| {
                let root = target.project_root;
                let is_new = !gwt::scheduler_prefs_path_for_repo_path(&root).exists()
                    && !gwt::workspace_state_path(&root).exists();
                (is_new || gwt::project_trust::was_taken_back(&root))
                    && gwt::project_trust::asks(&root, home)
            })
        }
    }
}

/// Whether tasks go on by themselves, for a project with a record.
fn runs(prefs: &std::path::Path) -> Option<bool> {
    prefs.exists().then(|| {
        gwt::load_scheduler_prefs(prefs)
            .is_ok_and(|prefs| prefs.enabled && prefs.person_stops.project.is_none())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_setup_seeds_a_dedicated_pm_and_four_specialists_once() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let tools = ["codex".to_string()];
        let saved = AppRuntime::first_run_setup_view(
            &tools,
            false,
            Some(SetupSave::ProjectManager(None, Some("Aoi".into()))),
        )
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
            Some(SetupSave::ProjectManager(
                Some(saved.members[1].member_id.clone()),
                None,
            )),
        )
        .is_err());
    }

    /// first-run-setup FR-052: asked about a project that gwt never opened, once
    /// it is under Git.
    #[test]
    fn only_a_new_project_under_git_is_asked_about() {
        use gwt::project_inspection::FolderShape;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        let folder = |name: &str| ProjectSource::Folder(project.join(name));
        let github = ProjectSource::Github("example/desk".into());
        let checkout = Some(FolderShape::Checkout);

        assert!(asks_trust(&github, None, &home));
        assert!(!asks_trust(&folder(""), Some(FolderShape::NoGit), &home));
        let done = gwt_core::process::hidden_command("git")
            .args(["init", "-q"])
            .current_dir(&project)
            .status();
        assert!(done.unwrap().success());
        for name in ["", "src"] {
            assert!(asks_trust(&folder(name), checkout, &home), "{name}");
        }

        let root = crate::resolve_project_target(&project)
            .unwrap()
            .project_root;
        for path in [
            gwt::scheduler_prefs_path_for_repo_path(&root),
            prefs_path(&github),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "{}").unwrap();
        }
        for name in ["", "src"] {
            assert!(!asks_trust(&folder(name), checkout, &home), "{name}");
        }
        assert!(!asks_trust(&github, None, &home));
        // Whoever took their yes back is asked again.
        gwt::project_trust::answer(&root, true, gwt::project_trust::noes_so_far()).unwrap();
        gwt::project_trust::take_back(&root).unwrap();
        for name in ["", "src"] {
            assert!(asks_trust(&folder(name), checkout, &home), "{name}");
        }
    }
}
