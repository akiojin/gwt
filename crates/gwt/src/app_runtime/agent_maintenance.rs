//! Per-tool admission and background work for supported-agent maintenance.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use gwt::agent_maintenance::{
    agent_versions, auto_update_refusal, install_plan, keep_refusal, latest_version,
    prepare_kept_version, remove_other_kept_versions, run_maintenance, supports_updates,
    update_available, version_is_current, MaintenanceAction, MaintenanceResult,
};

use gwt::agent_update_failures;
use gwt::official_install::{copies_to_settle, has_several_copies, use_official_copy};

use super::{
    AppRuntime, BackendEvent, ClientId, LaunchWizardMemoryCache, OutboundEvent, UserEvent,
};

const AGENT_MAINTENANCE_BUSY: &str =
    "Agent maintenance is in progress. Try launching the agent again when it finishes.";

#[derive(Default)]
pub(crate) struct AgentMaintenanceState {
    pub(crate) busy: bool,
    pub(crate) app_update_committing: bool,
    pub(super) catalog_generation: u64,
    /// The choices last saved here, for a catalog read before the save.
    saved_auto_update: Option<AutoUpdateChoices>,
    pub(super) deferred_startup_ready: bool,
    /// Projects whose PM waits for the update of its tool.
    held_pm_tabs: Vec<String>,
    /// Tools the running worker may replace. `None` while `busy` holds every
    /// agent launch.
    scope: Option<MaintenanceScope>,
}

#[derive(Clone, Default)]
struct AutoUpdateChoices {
    all: bool,
    tools: BTreeMap<String, bool>,
}

impl AutoUpdateChoices {
    fn of(agent: &gwt_config::AgentConfig) -> Self {
        Self {
            all: agent.auto_update,
            tools: agent.auto_update_tools.clone(),
        }
    }

    fn show(&self, agents: &mut [gwt::protocol::SupportedAgentView], auto_update: &mut bool) {
        *auto_update = self.all;
        for agent in agents {
            agent.auto_update = self.tools.get(&agent.id).copied();
        }
    }
}

/// What the maintenance worker is asked to do.
enum MaintenanceWork {
    One(String, MaintenanceAction),
    /// Every installed tool gwt can update, but the ones named.
    UpdateAllExcept(Vec<String>),
    /// Keep this version of the tool, or none.
    Keep {
        tool: String,
        version: Option<String>,
        /// No agent runs the tool, so the copies nobody keeps can go.
        unused: bool,
    },
}

enum MaintenanceScope {
    Only(Vec<String>),
    /// Startup auto-update before it knows which tools have a newer version:
    /// every tool gwt can update but the ones left alone, in use or chosen not
    /// to update by itself.
    AllExcept(Vec<String>),
}

/// Catalog command of the tool an agent identifier runs. Custom and
/// unidentified agents yield `None`, which callers treat as "any tool".
pub(super) fn catalog_tool(agent: Option<&str>) -> Option<&'static str> {
    match gwt_agent::resolve_agent_id(agent?)? {
        gwt_agent::AgentId::Custom(_) => None,
        id => gwt_agent::builtin_agent_descriptor_for_command(id.command())
            .map(|descriptor| descriptor.command),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AgentMaintenanceCompletion {
    pub(super) results: Vec<MaintenanceResult>,
    pub(super) cache: Option<LaunchWizardMemoryCache>,
    pub(super) catalog: Option<BackendEvent>,
}

pub(super) fn supported_agent_catalog(
    cache: &LaunchWizardMemoryCache,
    config_path: &Path,
    cwd: &Path,
) -> BackendEvent {
    let mut agents = cache.supported_agents();
    // Only the fixed catalog's metadata probes run concurrently. Each worker
    // owns one row, retaining catalog order and the existing per-probe deadline.
    std::thread::scope(|scope| {
        for agent in &mut agents {
            scope.spawn(move || {
                match copies_to_settle(&agent.id, config_path, cwd) {
                    Ok(copies) => {
                        if !copies.is_empty() {
                            agent.install = install_plan(&agent.id);
                        }
                        agent.copies = copies;
                    }
                    Err(error) => tracing::warn!(%error, tool = agent.id, "copies not read"),
                }
                match latest_version(&agent.id, config_path, cwd) {
                    Ok(Some(version)) => {
                        agent.update_available = agent.installed
                            && agent
                                .installed_version
                                .as_deref()
                                .is_some_and(|installed| update_available(installed, &version));
                        agent.up_to_date = agent.installed
                            && agent
                                .installed_version
                                .as_deref()
                                .is_some_and(|installed| version_is_current(installed, &version));
                        agent.available_version = Some(version);
                    }
                    Ok(None) => {
                        agent.update_check_error =
                            Some("Updater metadata unavailable for this agent.".into());
                    }
                    Err(error) => agent.update_check_error = Some(error),
                }
            });
        }
    });
    for agent in &mut agents {
        agent.update_failure = agent
            .available_version
            .as_deref()
            .filter(|_| agent.update_available)
            .and_then(|version| agent_update_failures::reason(&agent.id, version));
    }
    let mut auto_update = false;
    gwt_config::Settings::load_from_path(config_path)
        .map(|settings| {
            for agent in &mut agents {
                agent.kept_version = settings.agent.kept_versions.get(&agent.id).cloned();
            }
            AutoUpdateChoices::of(&settings.agent)
        })
        .unwrap_or_default()
        .show(&mut agents, &mut auto_update);
    BackendEvent::SupportedAgentList {
        agents,
        auto_update,
        maintenance_pending: false,
    }
}

/// The installed tools that `catalog` found a newer version of.
fn tools_to_update(
    catalog: &BackendEvent,
    skipped: &[String],
    config_path: &Path,
) -> Vec<(String, MaintenanceAction)> {
    let BackendEvent::SupportedAgentList { agents, .. } = catalog else {
        return Vec::new();
    };
    agents
        .iter()
        .filter(|agent| {
            agent.update_available
                && !skipped.contains(&agent.id)
                && gwt_agent::builtin_agent_descriptor_for_command(&agent.id)
                    .is_some_and(supports_updates)
                && !agent
                    .available_version
                    .as_deref()
                    .is_some_and(|version| agent_update_failures::is_put_off(&agent.id, version))
                // The person decides about those first.
                && !has_several_copies(&agent.id, config_path)
        })
        .map(|agent| (agent.id.clone(), MaintenanceAction::Update))
        .collect()
}

fn newest_versions(catalog: &BackendEvent) -> BTreeMap<String, String> {
    let BackendEvent::SupportedAgentList { agents, .. } = catalog else {
        return BTreeMap::new();
    };
    agents
        .iter()
        .filter_map(|agent| Some((agent.id.clone(), agent.available_version.clone()?)))
        .collect()
}

fn result_event(result: MaintenanceResult) -> BackendEvent {
    BackendEvent::SupportedAgentMaintenance {
        agent_id: result.agent_id,
        pending: false,
        success: Some(result.success),
        message: result.message,
        before_version: result.before_version,
        after_version: result.after_version,
    }
}

fn failed_result(
    agent_id: String,
    action: MaintenanceAction,
    message: String,
) -> MaintenanceResult {
    MaintenanceResult {
        agent_id,
        action,
        before_version: None,
        after_version: None,
        success: false,
        message,
        not_out_yet: false,
    }
}

/// Changes the agent settings in the file `explicit` names, or else in gwt's
/// own, and returns what `change` made of them.
fn save_agent_config<T>(
    explicit: Option<&Path>,
    change: impl FnOnce(&mut gwt_config::AgentConfig) -> T,
) -> Result<T, String> {
    let Some(path) = explicit else {
        let mut changed = None;
        gwt_config::Settings::update_global(|settings| {
            changed = Some(change(&mut settings.agent));
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        return changed.ok_or_else(|| "nothing was saved".into());
    };
    let mut settings = if path.exists() {
        gwt_config::Settings::load_from_path(path).map_err(|error| error.to_string())?
    } else {
        gwt_config::Settings::default()
    };
    let changed = change(&mut settings.agent);
    settings.save(path).map_err(|error| error.to_string())?;
    Ok(changed)
}

/// Puts the version in place first, so that a failure changes nothing.
fn keep_version(
    tool: &str,
    version: Option<String>,
    unused: bool,
    explicit_config: Option<&Path>,
    config_path: &Path,
    cwd: &Path,
) -> MaintenanceResult {
    let prepared = match &version {
        Some(version) => prepare_kept_version(tool, version, config_path, cwd),
        None => Ok(()),
    };
    let saved = prepared.and_then(|()| {
        save_agent_config(explicit_config, |agent| match &version {
            Some(version) => agent.kept_versions.insert(tool.into(), version.clone()),
            None => agent.kept_versions.remove(tool),
        })
    });
    match saved {
        Ok(before) => {
            if unused {
                remove_other_kept_versions(tool, version.as_deref());
            }
            MaintenanceResult {
                agent_id: tool.into(),
                action: MaintenanceAction::Keep,
                message: match &version {
                    Some(version) => format!("Agents that gwt starts from now on use {version}."),
                    None => "Agents that gwt starts from now on use the installed version.".into(),
                },
                before_version: before,
                after_version: version,
                success: true,
                not_out_yet: false,
            }
        }
        Err(message) => failed_result(
            tool.into(),
            MaintenanceAction::Keep,
            format!("The version was not changed: {message}"),
        ),
    }
}

impl AppRuntime {
    pub(crate) fn handle_supported_agent_catalog_ready(
        &mut self,
        client_id: ClientId,
        generation: u64,
        mut event: BackendEvent,
    ) -> Vec<OutboundEvent> {
        if generation != self.agent_maintenance.catalog_generation {
            return Vec::new();
        }
        if let BackendEvent::SupportedAgentList {
            agents,
            auto_update,
            maintenance_pending,
        } = &mut event
        {
            if let Some(saved) = &self.agent_maintenance.saved_auto_update {
                saved.show(agents, auto_update);
            }
            *maintenance_pending = self.agent_maintenance.busy;
        }
        // Tools installed outside gwt show up here first.
        if let BackendEvent::SupportedAgentList { agents, .. } = &event {
            self.start_pms_whose_tool_is_installed(agents);
        }
        vec![OutboundEvent::reply(client_id, event)]
    }

    /// Why `tool` cannot be installed or updated now. Only agents running
    /// that tool, and launches already bound to it, hold its admission.
    pub(super) fn agent_maintenance_rejection(&self, tool: &str) -> Option<String> {
        if self.agent_maintenance.busy {
            return Some(AGENT_MAINTENANCE_BUSY.into());
        }
        if self.agent_maintenance.app_update_committing {
            return Some(
                "gwt is applying an update. Start agent maintenance after it restarts.".into(),
            );
        }
        let name = gwt_agent::builtin_agent_descriptor_for_command(tool)
            .map_or(tool, |descriptor| descriptor.display_name);
        let uses = |agent: Option<&str>| catalog_tool(agent).is_none_or(|used| used == tool);
        let mut live = HashSet::new();
        let mut users = Vec::new();
        for tab in &self.tabs {
            for window in &tab.workspace.persisted().windows {
                let id = crate::combined_window_id(&tab.id, &window.id);
                if !crate::runtime_support::window_is_agent_pane(window)
                    || !(window.status == gwt::WindowProcessStatus::Starting
                        || self.runtimes.contains_key(&id))
                {
                    continue;
                }
                live.insert(id);
                if uses(window.agent_id.as_deref().or(window.preset.command_name())) {
                    let agent = window
                        .agent_name
                        .as_deref()
                        .or(window.purpose_title.as_deref())
                        .unwrap_or(&window.title);
                    users.push(match window.linked_issue_number {
                        Some(issue) => format!("{agent} (Issue #{issue})"),
                        None => agent.to_string(),
                    });
                }
            }
        }
        let mut detached: Vec<_> = self
            .active_agent_sessions
            .iter()
            .filter(|(id, session)| {
                self.runtimes.contains_key(*id)
                    && !live.contains(*id)
                    && uses(Some(&session.agent_id))
            })
            .map(|(_, session)| session.display_name.clone())
            .collect();
        detached.sort();
        users.extend(detached);
        if !users.is_empty() {
            return Some(format!(
                "{name} is in use by {}. Close those agent panes before maintenance.",
                users.join(", ")
            ));
        }
        // Launches that have not chosen a tool yet are not counted here:
        // `agent_maintenance_launch_block` refuses them if they pick this one.
        let pending_launch = self
            .pending_continue_work
            .values()
            .any(|pending| uses(Some(pending.work_agent_id.command())))
            || self
                .pending_startup_auto_resume_sessions
                .iter()
                .any(|pending| uses(Some(pending.session.agent_id.command())))
            || self.project_states.values().any(|state| {
                state
                    .pending_launch_wizard_materializations
                    .values()
                    .any(|session| uses(Some(&session.wizard.agent_id)))
            });
        pending_launch.then(|| {
            format!("{name} has a pending agent launch. Wait for it to start before maintenance.")
        })
    }

    /// Refuses a launch that would run a tool the maintenance worker may be
    /// replacing. Other tools keep launching.
    pub(super) fn agent_maintenance_launch_block(
        &self,
        agent: Option<&str>,
    ) -> Option<&'static str> {
        // What is left after the last update is to read the versions, which
        // stops no launch.
        if !self.agent_updates_are_running() {
            return None;
        }
        let untouched = match (&self.agent_maintenance.scope, catalog_tool(agent)) {
            (Some(MaintenanceScope::Only(targets)), Some(tool)) => {
                !targets.iter().any(|target| target == tool)
            }
            (Some(MaintenanceScope::AllExcept(skipped)), Some(tool)) => {
                skipped.iter().any(|skipped| skipped == tool)
                    || gwt_agent::builtin_agent_descriptor_for_command(tool)
                        .is_some_and(|descriptor| !supports_updates(descriptor))
            }
            _ => false,
        };
        (!untouched).then_some(AGENT_MAINTENANCE_BUSY)
    }

    /// Whether every automatic start waits, because nobody has said yet which
    /// tools the maintenance concerns. True asks for another drain when it ends.
    pub(super) fn every_start_waits_for_agent_updates(&mut self) -> bool {
        let waits = self.agent_maintenance.busy && self.agent_maintenance.scope.is_none();
        self.agent_maintenance.deferred_startup_ready |= waits;
        waits
    }

    /// Whether an automatic start of this tool waits for its update. True asks
    /// for another drain when the update ends.
    pub(super) fn start_waits_for_agent_update(&mut self, agent: Option<&str>) -> bool {
        let waits = self.agent_maintenance_launch_block(agent).is_some();
        self.agent_maintenance.deferred_startup_ready |= waits;
        waits
    }

    /// Whether some tool may still be replaced.
    pub(super) fn agent_updates_are_running(&self) -> bool {
        self.agent_maintenance.busy
            && !matches!(
                &self.agent_maintenance.scope,
                Some(MaintenanceScope::Only(targets)) if targets.is_empty()
            )
    }

    pub(super) fn hold_pm_for_agent_update(&mut self, tab_id: &str) {
        self.agent_maintenance.deferred_startup_ready = true;
        if !self.pm_waits_for_agent_update(tab_id) {
            self.agent_maintenance.held_pm_tabs.push(tab_id.to_string());
        }
    }

    pub(super) fn drop_pm_held_for_agent_update(&mut self, tab_id: &str) {
        self.agent_maintenance
            .held_pm_tabs
            .retain(|held| held != tab_id);
    }

    pub(super) fn pm_waits_for_agent_update(&self, tab_id: &str) -> bool {
        self.agent_maintenance
            .held_pm_tabs
            .iter()
            .any(|held| held == tab_id)
    }

    /// Queue the held PMs again. The ones whose tool is still being updated
    /// are held once more.
    pub(super) fn requeue_held_pms(&mut self) {
        for tab_id in std::mem::take(&mut self.agent_maintenance.held_pm_tabs) {
            if !self.pending_startup_pm_tabs.contains(&tab_id) {
                self.pending_startup_pm_tabs.push(tab_id);
            }
        }
    }

    /// The worker still replaces these tools and no other, so everything that
    /// runs on another tool starts now.
    pub(crate) fn handle_agent_update_targets(
        &mut self,
        targets: Vec<String>,
    ) -> Vec<OutboundEvent> {
        if !self.agent_maintenance.busy {
            return Vec::new();
        }
        self.agent_maintenance.scope = Some(MaintenanceScope::Only(targets));
        if std::mem::take(&mut self.agent_maintenance.deferred_startup_ready) {
            return self.startup_auto_resume_ready_events();
        }
        Vec::new()
    }

    pub(super) fn maintain_supported_agent_events(
        &mut self,
        client_id: ClientId,
        agent_id: String,
        action: MaintenanceAction,
    ) -> Vec<OutboundEvent> {
        if !matches!(
            action,
            MaintenanceAction::Install | MaintenanceAction::Update
        ) {
            return vec![OutboundEvent::reply(
                client_id,
                result_event(failed_result(
                    agent_id,
                    action,
                    "Only a person can do this, under Tools.".into(),
                )),
            )];
        }
        if let Some(version) = self.kept_version_of(&agent_id) {
            return vec![OutboundEvent::reply(
                client_id,
                result_event(failed_result(
                    agent_id,
                    action,
                    format!("gwt keeps version {version} of this tool. Stop keeping it before you update."),
                )),
            )];
        }
        self.begin_agent_maintenance(client_id, agent_id, action)
    }

    /// The person leaves only the copy its maker's own way installs
    /// (tools-and-accounts FR-041). A version gwt keeps is not one of them.
    pub(super) fn use_official_agent_events(
        &mut self,
        client_id: ClientId,
        agent_id: String,
    ) -> Vec<OutboundEvent> {
        self.begin_agent_maintenance(client_id, agent_id, MaintenanceAction::UseOfficial)
    }

    fn begin_agent_maintenance(
        &mut self,
        client_id: ClientId,
        agent_id: String,
        action: MaintenanceAction,
    ) -> Vec<OutboundEvent> {
        if let Some(message) = self.agent_maintenance_rejection(&agent_id) {
            return vec![OutboundEvent::reply(
                client_id,
                result_event(failed_result(agent_id, action, message)),
            )];
        }
        if gwt_agent::builtin_agent_descriptor_for_command(&agent_id).is_none() {
            return vec![OutboundEvent::reply(
                client_id,
                result_event(failed_result(
                    agent_id,
                    action,
                    "Unknown supported agent.".into(),
                )),
            )];
        }
        if let Err(message) =
            self.spawn_agent_maintenance(MaintenanceWork::One(agent_id.clone(), action))
        {
            return vec![OutboundEvent::reply(
                client_id,
                result_event(failed_result(agent_id, action, message)),
            )];
        }
        vec![OutboundEvent::broadcast(
            BackendEvent::SupportedAgentMaintenance {
                agent_id,
                pending: true,
                success: None,
                message: "Agent maintenance is in progress.".into(),
                before_version: None,
                after_version: None,
            },
        )]
    }

    fn kept_version_of(&self, tool: &str) -> Option<String> {
        let path = self.profile_config_path().ok()?;
        let settings = gwt_config::Settings::load_from_path(&path).ok()?;
        settings.agent.kept_versions.get(tool).cloned()
    }

    pub(super) fn list_agent_versions(&self, client_id: ClientId, tool: String) {
        let config_path = self.profile_config_path();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let proxy = self.proxy.clone();
        self.blocking_tasks.spawn_reading(move || {
            let found = config_path.and_then(|path| agent_versions(&tool, &path, &cwd));
            let (versions, error) = match found {
                Ok(versions) => (versions, None),
                Err(error) => (Vec::new(), Some(error)),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                client_id,
                BackendEvent::AgentVersions {
                    agent_id: tool,
                    versions,
                    error,
                },
            )]));
        });
    }

    /// Agents that run stay on the version they started with: the kept one is
    /// a copy of its own, so nothing under them is replaced.
    pub(super) fn keep_agent_version_events(
        &mut self,
        client_id: ClientId,
        tool: String,
        version: Option<String>,
    ) -> Vec<OutboundEvent> {
        let refused = if self.agent_maintenance.busy {
            Some(AGENT_MAINTENANCE_BUSY.to_string())
        } else if self.agent_maintenance.app_update_committing {
            Some("gwt is applying an update. Choose the version after it restarts.".into())
        } else {
            match gwt_agent::builtin_agent_descriptor_for_command(&tool) {
                Some(descriptor) => keep_refusal(descriptor),
                None => Some("Unknown supported agent.".into()),
            }
        };
        let work = MaintenanceWork::Keep {
            tool: tool.clone(),
            version,
            unused: self.agent_maintenance_rejection(&tool).is_none(),
        };
        let started = match refused {
            Some(message) => Err(message),
            None => self.spawn_agent_maintenance(work),
        };
        if let Err(message) = started {
            return vec![OutboundEvent::reply(
                client_id,
                result_event(failed_result(tool, MaintenanceAction::Keep, message)),
            )];
        }
        vec![OutboundEvent::broadcast(
            BackendEvent::SupportedAgentMaintenance {
                agent_id: tool,
                pending: true,
                success: None,
                message: "Changing the version gwt uses.".into(),
                before_version: None,
                after_version: None,
            },
        )]
    }

    /// `tool` chooses for that tool alone; without `enabled` it goes back to
    /// the choice for all tools (tools-and-accounts FR-039).
    pub(super) fn set_agent_auto_update_events(
        &mut self,
        client_id: ClientId,
        tool: Option<String>,
        enabled: Option<bool>,
    ) -> Vec<OutboundEvent> {
        let refused = match &tool {
            Some(tool) => match gwt_agent::builtin_agent_descriptor_for_command(tool) {
                Some(descriptor) => auto_update_refusal(descriptor),
                None => Some("Unknown supported agent.".into()),
            },
            None if enabled.is_none() => Some("Choose on or off for all tools.".into()),
            None => None,
        };
        let result = match refused {
            Some(message) => Err(message),
            None => save_agent_config(self.profile_config_path.as_deref(), |agent| {
                agent.choose_auto_update(tool.as_deref(), enabled);
                AutoUpdateChoices::of(agent)
            }).map_err(|message| {
                format!("Cannot save automatic agent updates: {message}. Check configuration permissions and retry.")
            }),
        };
        match result {
            Ok(saved) => {
                self.agent_maintenance.saved_auto_update = Some(saved);
                self.spawn_supported_agent_list(client_id);
                Vec::new()
            }
            Err(message) => vec![OutboundEvent::reply(
                client_id,
                result_event(failed_result(
                    String::new(),
                    MaintenanceAction::Update,
                    message,
                )),
            )],
        }
    }

    /// Called once before startup can create agent panes. This never installs
    /// missing agents, and changing the setting does not invoke this method.
    /// Tools already in use, and those chosen not to update by themselves, are
    /// skipped; the rest still update.
    pub(super) fn start_agent_auto_update(&mut self) {
        let Some(settings) = self
            .profile_config_path()
            .ok()
            .and_then(|path| gwt_config::Settings::load_from_path(&path).ok())
        else {
            return;
        };
        let updatable: Vec<_> = gwt_agent::builtin_agent_descriptors()
            .iter()
            .filter(|descriptor| supports_updates(descriptor))
            .map(|descriptor| descriptor.command)
            .collect();
        let skipped: Vec<_> = updatable
            .iter()
            .filter(|tool| {
                !settings.agent.updates_by_itself(tool)
                    || settings.agent.kept_versions.contains_key(**tool)
                    || self.agent_maintenance_rejection(tool).is_some()
            })
            .map(|tool| tool.to_string())
            .collect();
        if skipped.len() == updatable.len() {
            return;
        }
        if let Err(error) = self.spawn_agent_maintenance(MaintenanceWork::UpdateAllExcept(skipped))
        {
            tracing::warn!(%error, "automatic agent maintenance could not start");
        }
    }

    fn spawn_agent_maintenance(&mut self, work: MaintenanceWork) -> Result<(), String> {
        let explicit_config = self.profile_config_path.clone();
        let config_path = self.profile_config_path()?;
        let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
        let mut cache = self.launch_wizard_cache.clone();
        let proxy = self.proxy.clone();
        self.agent_maintenance.catalog_generation = self
            .agent_maintenance
            .catalog_generation
            .checked_add(1)
            .expect("supported agent catalog generation exhausted");
        self.agent_maintenance.busy = true;
        self.agent_maintenance.scope = Some(match &work {
            MaintenanceWork::One(tool, _) | MaintenanceWork::Keep { tool, .. } => {
                MaintenanceScope::Only(vec![tool.clone()])
            }
            MaintenanceWork::UpdateAllExcept(skipped) => {
                MaintenanceScope::AllExcept(skipped.clone())
            }
        });
        let spawn = self.blocking_tasks.try_spawn(move || {
            // The commands themselves leave no line in the log.
            let started = std::time::Instant::now();
            let fallback = match &work {
                MaintenanceWork::One(tool, action) => (tool.clone(), *action),
                MaintenanceWork::Keep { tool, .. } => (tool.clone(), MaintenanceAction::Keep),
                MaintenanceWork::UpdateAllExcept(_) => {
                    ("auto-update".into(), MaintenanceAction::Update)
                }
            };
            let completion = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Only a failure nobody waits for is kept for later.
                let mut unattended = BTreeMap::new();
                let targets = match work {
                    MaintenanceWork::One(tool, action) => vec![(tool, action)],
                    MaintenanceWork::Keep {
                        tool,
                        version,
                        unused,
                    } => {
                        let kept = keep_version(
                            &tool,
                            version,
                            unused,
                            explicit_config.as_deref(),
                            &config_path,
                            &cwd,
                        );
                        cache.refresh_agent_options_for_profile(&config_path, &cwd);
                        let catalog = supported_agent_catalog(&cache, &config_path, &cwd);
                        return AgentMaintenanceCompletion {
                            results: vec![kept],
                            cache: Some(cache),
                            catalog: Some(catalog),
                        };
                    }
                    MaintenanceWork::UpdateAllExcept(skipped) => {
                        cache.refresh_agent_options_for_profile(&config_path, &cwd);
                        let catalog = supported_agent_catalog(&cache, &config_path, &cwd);
                        let targets = tools_to_update(&catalog, &skipped, &config_path);
                        // With nothing to replace, what it has read is enough.
                        if targets.is_empty() {
                            return AgentMaintenanceCompletion {
                                results: Vec::new(),
                                cache: Some(cache),
                                catalog: Some(catalog),
                            };
                        }
                        let tools: Vec<_> = targets.iter().map(|(tool, _)| tool.clone()).collect();
                        tracing::info!(
                            ?tools,
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            "automatic agent update: replacing tools"
                        );
                        proxy.send(UserEvent::AgentUpdateTargets(tools));
                        unattended = newest_versions(&catalog);
                        targets
                    }
                };
                let mut waiting: Vec<_> = targets.iter().map(|(tool, _)| tool.clone()).collect();
                let results = targets
                    .into_iter()
                    .map(|(id, action)| {
                        let result = match action {
                            MaintenanceAction::UseOfficial => {
                                use_official_copy(&id, &config_path, &cwd)
                            }
                            _ => run_maintenance(&id, action, &config_path, &cwd),
                        };
                        let version = unattended.get(&id).map(String::as_str);
                        agent_update_failures::note(&result, version);
                        // Updated or not, nothing touches this tool any more.
                        waiting.retain(|tool| *tool != id);
                        proxy.send(UserEvent::AgentUpdateTargets(waiting.clone()));
                        result
                    })
                    .collect();
                cache.refresh_agent_options_for_profile(&config_path, &cwd);
                let catalog = supported_agent_catalog(&cache, &config_path, &cwd);
                AgentMaintenanceCompletion {
                    results,
                    cache: Some(cache),
                    catalog: Some(catalog),
                }
            }))
            .unwrap_or_else(|_| AgentMaintenanceCompletion {
                results: vec![failed_result(
                    fallback.0,
                    fallback.1,
                    "Agent maintenance worker failed. Try again.".into(),
                )],
                cache: None,
                catalog: None,
            });
            let updated: Vec<_> = completion
                .results
                .iter()
                .map(|result| (result.agent_id.as_str(), result.success))
                .collect();
            tracing::info!(
                results = ?updated,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "agent maintenance finished"
            );
            proxy.send(UserEvent::SupportedAgentMaintenanceComplete(Box::new(
                completion,
            )));
        });
        if let Err(error) = spawn {
            self.agent_maintenance.busy = false;
            self.agent_maintenance.scope = None;
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn handle_supported_agent_maintenance_complete(
        &mut self,
        completion: AgentMaintenanceCompletion,
    ) -> Vec<OutboundEvent> {
        self.agent_maintenance.catalog_generation = self
            .agent_maintenance
            .catalog_generation
            .checked_add(1)
            .expect("supported agent catalog generation exhausted");
        self.agent_maintenance.busy = false;
        self.agent_maintenance.scope = None;
        let mut events: Vec<_> = completion
            .results
            .into_iter()
            .map(|result| OutboundEvent::broadcast(result_event(result)))
            .collect();
        if let Some(cache) = completion.cache {
            self.launch_wizard_cache = cache;
            let contexts: Vec<_> = self
                .project_states
                .values()
                .filter(|state| state.launch_wizard.is_some())
                .map(|state| state.context.clone())
                .collect();
            for context in contexts {
                self.refresh_open_launch_wizard_from_cache(&context);
                events.push(self.launch_wizard_state_outbound(&context));
            }
        }
        if let Some(mut catalog) = completion.catalog {
            if let BackendEvent::SupportedAgentList {
                agents,
                auto_update,
                maintenance_pending,
            } = &mut catalog
            {
                if let Some(saved) = &self.agent_maintenance.saved_auto_update {
                    saved.show(agents, auto_update);
                }
                *maintenance_pending = false;
            }
            if let BackendEvent::SupportedAgentList { agents, .. } = &catalog {
                self.start_pms_whose_tool_is_installed(agents);
            }
            events.push(OutboundEvent::broadcast(catalog));
        }
        if std::mem::take(&mut self.agent_maintenance.deferred_startup_ready) {
            events.extend(self.startup_auto_resume_ready_events());
        }
        events
    }
}
