use super::*;
use crate::agent_names::Proficiency;
use crate::environment_choice::{self, kept_from_agents, Place};
use crate::execution_environments::{self, takes_work, tool_name, Store};
use crate::launch_wizard::model_ranks::{
    first_level_offered, has_levels, level_unavailable, model_for, RankedModel,
};
use gwt_agent::model_connection::OtherCompany;

/// Issue #7741 (SPEC #7007 item 82): one entry of a project's "available
/// execution environments" list. The order of the list is the priority.
///
/// The tool is saved with the id because it never changes for an environment,
/// so choosing a launch candidate needs no other file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectExecutionEnvironment {
    pub environment_id: String,
    /// Command id of the tool this environment starts sessions with.
    pub tool: String,
    /// Issue #4777: the Docker service of this project its agents run in.
    /// Unset keeps the launch candidate's own service and lifecycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker_service: Option<String>,
    /// How that service is made ready. It has no meaning without a service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker_lifecycle_intent: Option<gwt_agent::DockerLifecycleIntent>,
}

/// Keep the first entry per environment. Several environments may start
/// sessions with the same tool; a launch then takes the first of them.
pub fn normalize_project_execution_environments(
    list: Vec<ProjectExecutionEnvironment>,
) -> Vec<ProjectExecutionEnvironment> {
    let mut seen = BTreeSet::new();
    list.into_iter()
        .filter_map(|entry| {
            let tool = normalize_scheduler_provider(&entry.tool)?;
            let environment_id = entry.environment_id.trim().to_string();
            let docker_service = entry
                .docker_service
                .map(|service| service.trim().to_string())
                .filter(|service| !service.is_empty());
            (!environment_id.is_empty() && seen.insert(environment_id.clone())).then_some(
                ProjectExecutionEnvironment {
                    environment_id,
                    tool,
                    docker_lifecycle_intent: entry
                        .docker_lifecycle_intent
                        .filter(|_| docker_service.is_some()),
                    docker_service,
                },
            )
        })
        .collect()
}

fn environment_candidate(tool: &str) -> SchedulerLaunchProfile {
    SchedulerLaunchProfile::for_tool(tool)
}

/// The tools a project's agents may start with, in the machine's order. A
/// saved list says which environments the project uses, never their order (the
/// runtime-environment-model specification, FR-015). A project that saved none
/// uses every environment of the machine that work can be handed to.
pub(super) fn agent_environment_tools(
    saved: &[ProjectExecutionEnvironment],
    store: Option<&Store>,
) -> Option<Vec<String>> {
    let mut list = normalize_project_execution_environments(saved.to_vec());
    let of_retired_account = |entry: &ProjectExecutionEnvironment| {
        execution_environments::is_retired(&entry.tool)
            && execution_environments::carries_own_account(&entry.tool)
    };
    let chose_one = list.iter().any(of_retired_account);
    list.retain(|entry| !execution_environments::is_retired(&entry.tool));
    if chose_one && list.is_empty() {
        // Its account was chosen, so no other plan is used instead
        // (tools-and-accounts FR-055).
        return Some(Vec::new());
    }
    if let Some(store) = store {
        if list.is_empty() {
            let mut seen = BTreeSet::new();
            list = store
                .environments
                .iter()
                .filter(|environment| {
                    takes_work(&environment.via_tool) && seen.insert(environment.via_tool.clone())
                })
                .map(|environment| ProjectExecutionEnvironment {
                    environment_id: environment.id.clone(),
                    tool: environment.via_tool.clone(),
                    ..Default::default()
                })
                .collect();
        }
        store.order_environments(&mut list);
    }
    let mut seen = BTreeSet::new();
    (!list.is_empty()).then(|| {
        list.into_iter()
            .filter(|entry| {
                store.is_none_or(|store| !store.environment_was_deleted(&entry.environment_id))
            })
            .map(|entry| entry.tool)
            .filter(|tool| seen.insert(tool.clone()))
            .collect()
    })
}

impl SchedulerLaunchProfile {
    /// A candidate that starts `tool` with the tool's own defaults.
    pub fn for_tool(tool: &str) -> Self {
        Self {
            agent_member_id: None,
            agent_id: tool.to_string(),
            model: None,
            reasoning: None,
            version: None,
            session_mode: Default::default(),
            skip_permissions: false,
            fast_mode: false,
            codex_speed: Default::default(),
            runtime_inherit: false,
            runtime_target: Default::default(),
            docker_service: None,
            docker_lifecycle_intent: Default::default(),
            windows_shell: None,
            prefer_for: Vec::new(),
        }
    }
}

/// What one read-only pass over many Issues looked up on this computer: the
/// environments, the models of each tool, and what is left on each sign-in.
/// Issues that ask for the same work share the answer (Issue #8121).
#[derive(Default)]
pub(crate) struct EnvironmentLookups {
    store: std::cell::OnceCell<Option<Store>>,
    works: std::cell::RefCell<Vec<LookedUpWork>>,
}

struct LookedUpWork {
    decided: IssueWorkSettings,
    work: IssueWorkSettings,
    /// The tool that starts it, for the normal and for a faster speed.
    tools: [Option<Option<String>>; 2],
}

impl EnvironmentLookups {
    /// `None` when the environments cannot be read.
    pub(super) fn store(&self) -> Option<&Store> {
        self.store
            .get_or_init(|| execution_environments::load_for_work().ok())
            .as_ref()
    }

    /// [`SchedulerPrefs::work_to_start`] for an Issue.
    pub(super) fn work_to_start(
        &self,
        prefs: &SchedulerPrefs,
        issue_number: u64,
    ) -> IssueWorkSettings {
        let decided = prefs.issue_work_settings(issue_number);
        if let Some(known) = self
            .works
            .borrow()
            .iter()
            .find(|known| known.decided == decided)
        {
            return known.work.clone();
        }
        let work = prefs.work_to_start(self.store(), issue_number, None);
        self.works.borrow_mut().push(LookedUpWork {
            decided,
            work: work.clone(),
            tools: [None, None],
        });
        work
    }

    /// [`SchedulerPrefs::agent_environment_tool`] for work from
    /// [`Self::work_to_start`], with every tool usable.
    pub(super) fn environment_tool(
        &self,
        prefs: &SchedulerPrefs,
        store: &Store,
        work: &IssueWorkSettings,
        fast: bool,
    ) -> Option<String> {
        let speed = usize::from(fast);
        let position = self
            .works
            .borrow()
            .iter()
            .position(|known| known.work == *work);
        if let Some(position) = position {
            if let Some(tool) = &self.works.borrow()[position].tools[speed] {
                return tool.clone();
            }
        }
        let tool = prefs.agent_environment_tool(store, Some(work.clone()), fast, |_| true);
        if let Some(position) = position {
            self.works.borrow_mut()[position].tools[speed] = Some(tool.clone());
        }
        tool
    }
}

/// Whether a tool has no model for this work, asked once for each tool.
/// Issue #9052: there is no other environment to pass on to.
pub(super) fn levels_missing(work: Option<IssueWorkSettings>) -> impl Fn(&str) -> bool {
    let known = std::cell::RefCell::new(BTreeMap::<String, bool>::new());
    move |tool| {
        let Some(work) = &work else {
            return false;
        };
        if let Some(missing) = known.borrow().get(tool) {
            return *missing;
        }
        let level = if work.level_decided {
            work.level
        } else {
            first_level_offered(&[tool.to_string()], work.level)
        };
        let missing = level_unavailable(tool, level).is_some();
        known.borrow_mut().insert(tool.to_string(), missing);
        missing
    }
}

fn is_fast(store: &Store, traits: &crate::agent_names::AgentTraits) -> bool {
    use crate::agent_names::TraitSpeed;
    store
        .speed
        .or(traits.speed)
        .is_some_and(|speed| speed != TraitSpeed::Normal)
}

/// What a project uses of this computer's accounts (tools-and-accounts FR-031).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEnvironmentChoice {
    /// See [`SchedulerPrefs::environments_off`].
    pub off: Option<BTreeSet<String>>,
    /// See [`SchedulerPrefs::sign_ins_off`].
    pub sign_ins_off: BTreeSet<String>,
    /// See [`SchedulerPrefs::environments_known`].
    pub known: Option<BTreeSet<String>>,
}

impl ProjectEnvironmentChoice {
    /// Every account of this computer, also ones added later, or only the
    /// chosen ones.
    pub fn of_accounts(chosen: Option<BTreeSet<String>>) -> Self {
        Self {
            off: Some(BTreeSet::new()),
            sign_ins_off: BTreeSet::new(),
            known: chosen,
        }
    }
}

impl SchedulerPrefs {
    /// The tools the project's agents start with, in the order they are tried,
    /// or `None` when neither the project nor its agents name one.
    pub(super) fn environment_tools(&self) -> Option<Vec<String>> {
        self.environment_tools_in(execution_environments::load_for_work().ok().as_ref())
    }

    /// The usage limits in force, for each tool that they stop. One account is
    /// one allowance however many tools use it (tools-and-accounts FR-007), so
    /// a tool waits with the one that was refused while it has no other account.
    pub(crate) fn holds_by_account(&self, store: &Store) -> BTreeMap<String, String> {
        let mut holds = self.provider_quota_holds.clone();
        if holds.is_empty() {
            return holds;
        }
        let store = store.used_by(self);
        // Nothing goes on with an account that waits for the person's yes.
        let waiting = store.accounts_that_wait_for_a_yes();
        let accounts = |tool: &str| -> Vec<&str> {
            let places = store
                .environments
                .iter()
                .filter(|environment| environment.via_tool == tool);
            let places: Vec<_> = places.collect();
            store
                .accounts
                .iter()
                .filter(|account| !waiting.contains(&account.id))
                .filter(|account| places.iter().any(|place| store.runs_in(account, place)))
                .map(|account| account.id.as_str())
                .collect()
        };
        let mut limited = BTreeMap::<&str, &String>::new();
        for (tool, reset_at) in &self.provider_quota_holds {
            for account in accounts(tool) {
                let first = limited.entry(account).or_insert(reset_at);
                *first = (*first).min(reset_at);
            }
        }
        for environment in &store.environments {
            let tool = &environment.via_tool;
            if holds.contains_key(tool) {
                continue;
            }
            // The first account that is back is enough to go on.
            let resets: Option<Vec<_>> = accounts(tool)
                .into_iter()
                .map(|account| limited.get(account).copied())
                .collect();
            if let Some(reset_at) = resets.and_then(|resets| resets.into_iter().min()) {
                holds.insert(tool.clone(), reset_at.clone());
            }
        }
        holds
    }

    pub(super) fn environment_tools_in(&self, store: Option<&Store>) -> Option<Vec<String>> {
        let mut tools = self.listed_environment_tools(store)?;
        // With every tool turned off the work waits.
        tools.retain(|tool| store.is_none_or(|store| !store.tool_is_off(tool)));
        // The key of another company stays on this computer, so it works in no
        // container (runtime-environment-model FR-035).
        if tools
            .iter()
            .any(|tool| OtherCompany::from_tool(tool).is_some())
            && !store.is_some_and(|store| self.runs_on_this_computer(store))
        {
            tools.retain(|tool| OtherCompany::from_tool(tool).is_none());
        }
        Some(tools)
    }

    fn listed_environment_tools(&self, store: Option<&Store>) -> Option<Vec<String>> {
        if self.environments_off.is_none() {
            return agent_environment_tools(&self.execution_environments, store);
        }
        // A project that uses none of this computer's environments waits; it
        // never goes back to one it leaves out.
        let used = store
            .and_then(|store| self.followed_environments(store))
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        Some(
            used.into_iter()
                .map(|entry| entry.tool)
                .filter(|tool| takes_work(tool) && seen.insert(tool.clone()))
                .collect(),
        )
    }

    /// The saved list's tools, or `None` when the list was never saved and a
    /// pool that names no agent chooses as it always did.
    fn saved_environment_tools(&self, store: Option<&Store>) -> Option<Vec<String>> {
        if self.execution_environments.is_empty() && self.environments_off.is_none() {
            return None;
        }
        let mut tools = self.environment_tools_in(store)?;
        if let Some(store) = store {
            self.leave_out_what_waits_for_a_yes(store, &mut tools);
        }
        Some(tools)
    }

    /// Nothing starts by itself where each use is billed and the person has
    /// not said so (tools-and-accounts FR-008).
    fn leave_out_what_waits_for_a_yes(&self, store: &Store, tools: &mut Vec<String>) {
        let used = store.used_by(self);
        tools.retain(|tool| !used.tool_waits_for_a_yes(tool));
    }

    /// The level of work that has none yet. What waits for a yes offers none
    /// while another tool can start.
    fn level_that_can_start(
        &self,
        store: Option<&Store>,
        tools: &[String],
        level: Proficiency,
    ) -> Proficiency {
        let mut open = tools.to_vec();
        if let Some(store) = store {
            self.leave_out_what_waits_for_a_yes(store, &mut open);
        }
        first_level_offered(if open.is_empty() { tools } else { &open }, level)
    }

    fn knows(&self, id: &str) -> bool {
        self.environments_known
            .as_ref()
            .is_none_or(|known| known.contains(id))
    }

    /// Whether the project uses an environment: one that an account it uses
    /// runs in. Without such an account nothing starts there, not even on the
    /// tool's own sign-in.
    pub(crate) fn uses_environment(
        &self,
        store: &Store,
        environment: &execution_environments::ExecutionEnvironment,
    ) -> bool {
        let off = self.environments_off.as_ref();
        if off.is_some_and(|off| off.contains(&environment.id)) {
            return false;
        }
        let mut accounts = store
            .accounts
            .iter()
            .filter(|account| store.runs_in(account, environment))
            .peekable();
        match accounts.peek() {
            Some(_) => accounts.any(|account| self.uses_sign_in(&account.id)),
            None => self.knows(&environment.id),
        }
    }

    /// Whether the project uses a sign-in of this computer.
    pub fn uses_sign_in(&self, account_id: &str) -> bool {
        // A project with a choice of its own sends work to another company only
        // where that names the company's key (tools-and-accounts FR-034).
        let named = || {
            self.uses_same_accounts()
                || self
                    .environments_known
                    .as_ref()
                    .is_some_and(|known| known.contains(account_id))
        };
        self.knows(account_id)
            && !self.sign_ins_off.contains(account_id)
            && (!execution_environments::model_servers::is_server(account_id) || named())
    }

    /// Whether the project uses this computer's accounts as they are, also
    /// ones added later (tools-and-accounts FR-031).
    pub fn uses_same_accounts(&self) -> bool {
        self.takes_later_environments()
            && self.sign_ins_off.is_empty()
            && self
                .environments_off
                .as_ref()
                .is_none_or(BTreeSet::is_empty)
    }

    /// Where the tasks of the project run: its own choice, else what the
    /// environments of `list` and the saved candidates say. `None` when those
    /// differ.
    pub fn where_tasks_run(
        &self,
        store: &Store,
        list: &[ProjectExecutionEnvironment],
    ) -> Option<gwt_agent::LaunchRuntimeTarget> {
        if self.runs_on.is_some() {
            return self.runs_on;
        }
        let mut places = list.iter().map(|entry| {
            store
                .environment(&entry.environment_id)
                .and_then(|environment| environment.runtime.runtime_target)
                .or_else(|| {
                    self.launch_profiles
                        .iter()
                        .find(|profile| profile.agent_id == entry.tool)
                        .map(|profile| profile.runtime_target)
                })
                .unwrap_or_default()
        });
        let first = places.next().unwrap_or_default();
        places.all(|place| place == first).then_some(first)
    }

    /// Whether the tasks run outside Docker, whatever tool starts them.
    fn runs_on_this_computer(&self, store: &Store) -> bool {
        let (_, mut list) = execution_environments::project_list(store, self);
        list.retain(|entry| OtherCompany::from_tool(&entry.tool).is_none());
        self.where_tasks_run(store, &list) == Some(gwt_agent::LaunchRuntimeTarget::Host)
    }

    /// Whether what is added to this computer later is used here too.
    pub fn takes_later_environments(&self) -> bool {
        self.environments_known.is_none()
            && (self.environments_off.is_some() || self.execution_environments.is_empty())
    }

    pub fn environment_choice(&self) -> ProjectEnvironmentChoice {
        ProjectEnvironmentChoice {
            off: self.environments_off.clone(),
            sign_ins_off: self.sign_ins_off.clone(),
            known: self.environments_known.clone(),
        }
    }

    /// This computer's environments in its order, without the ones the project
    /// leaves out. `None` while the project keeps a list of its own.
    pub(crate) fn followed_environments(
        &self,
        store: &Store,
    ) -> Option<Vec<ProjectExecutionEnvironment>> {
        self.environments_off.as_ref()?;
        let mut list: Vec<_> = store
            .environments
            .iter()
            .filter(|environment| self.uses_environment(store, environment))
            .map(|environment| {
                let kept = self
                    .execution_environments
                    .iter()
                    .find(|entry| entry.environment_id == environment.id);
                ProjectExecutionEnvironment {
                    environment_id: environment.id.clone(),
                    tool: environment.via_tool.clone(),
                    ..kept.cloned().unwrap_or_default()
                }
            })
            .collect();
        store.order_environments(&mut list);
        Some(list)
    }

    /// The tools launches use today, in the order they are tried. This is the
    /// list a project shows before it has saved one, so saving it unchanged
    /// changes nothing.
    pub fn current_launch_tools(&self) -> Vec<String> {
        let pool = self.launch_profile_pool();
        let candidates: Vec<_> = match pool.first() {
            // A registered agent at the head fixes the tool.
            Some(head) if head.agent_member_id.is_some() => vec![head.clone()],
            _ => pool,
        };
        let mut seen = BTreeSet::new();
        candidates
            .iter()
            .filter_map(|profile| normalize_scheduler_provider(&profile.agent_id))
            .filter(|tool| seen.insert(tool.clone()))
            .collect()
    }

    /// Candidates of a pool that names no registered agent, limited to the
    /// project's environments and put in their priority order. An environment
    /// the pool has no candidate for starts with the tool's defaults.
    pub(super) fn environment_candidates(
        &self,
        pool: Vec<SchedulerLaunchProfile>,
    ) -> Vec<SchedulerLaunchProfile> {
        let store = execution_environments::load_for_work().ok();
        let retired = |profile: &SchedulerLaunchProfile| {
            execution_environments::is_retired(&profile.agent_id)
        };
        let tools = match self.saved_environment_tools(store.as_ref()) {
            Some(tools) => tools,
            // Nothing is left of what was saved: the project goes on like one
            // that saved nothing (tools-and-accounts FR-055).
            None if !pool.is_empty() && pool.iter().all(retired) => {
                let mut tools = self
                    .environment_tools_in(store.as_ref())
                    .unwrap_or_default();
                if let Some(store) = &store {
                    self.leave_out_what_waits_for_a_yes(store, &mut tools);
                }
                tools
            }
            None => return pool.into_iter().filter(|saved| !retired(saved)).collect(),
        };
        tools
            .iter()
            .map(|tool| {
                pool.iter()
                    .find(|profile| {
                        normalize_scheduler_provider(&profile.agent_id).as_ref() == Some(tool)
                    })
                    .cloned()
                    .unwrap_or_else(|| environment_candidate(tool))
            })
            .collect()
    }

    /// The saved pool as launches use it now: registered agents on the
    /// environment they start with, any other pool limited to the project's
    /// environments.
    pub fn preview_launch_profile_pool(
        &self,
        issue_number: Option<u64>,
    ) -> Vec<SchedulerLaunchProfile> {
        let pool = self.launch_profile_pool();
        if pool
            .first()
            .is_some_and(|profile| profile.agent_member_id.is_some())
        {
            return self.agent_candidates_on_environment(
                pool,
                Some(self.work_to_start(
                    execution_environments::load_for_work().ok().as_ref(),
                    issue_number.unwrap_or_default(),
                    None,
                )),
                |_| true,
            );
        }
        self.environment_candidates(pool)
    }

    /// The Issue's work settings as its next session starts. `own_tool` is the
    /// agent's registered tool, used where neither the project nor the machine
    /// has a list.
    pub(crate) fn work_to_start(
        &self,
        store: Option<&Store>,
        issue_number: u64,
        own_tool: Option<&str>,
    ) -> IssueWorkSettings {
        let mut work = self.issue_work_settings(issue_number);
        work.left_at_limit = store.and_then(|store| {
            let records = &self.autonomous_records;
            let record = (records.iter()).find(|record| record.issue_number == issue_number)?;
            let tool = record.left_at_limit.as_ref()?;
            let now = gwt_core::timestamp::UtcTimestamp::now();
            hold_reset_after(&self.holds_by_account(store), tool, now)?;
            Some(tool.clone())
        });
        if !work.level_decided {
            let tools = self
                .environment_tools_in(store)
                .unwrap_or_else(|| own_tool.map(str::to_string).into_iter().collect());
            work.level = self.level_that_can_start(store, &tools, work.level);
        }
        work
    }

    /// The environments that can start this work now, in the machine's order:
    /// not held by a limit, and with a model of the Issue's level. A tool that
    /// chooses its own model may run any, so it is taken only where the
    /// project has no other kind.
    fn places(
        &self,
        store: &Store,
        tools: Vec<String>,
        work: &IssueWorkSettings,
        fast: bool,
        mut usable: impl FnMut(&str) -> bool,
    ) -> Vec<Place> {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let holds = self.holds_by_account(store);
        let store = &store.used_by(self);
        let limits = crate::usage_reading::accounts();
        let model_at = |tool: &str, level| match model_for(tool, level) {
            RankedModel::Model(model) => Some(model),
            _ => None,
        };
        let room = |tool: &str, model: &str, least| {
            crate::usage_reading::account_with_room(&limits, store, tool, model, least, now).1
        };
        // Where the Project Manager would start; nothing here knows its Session.
        let its_places = crate::pm_registry::project_manager_places(store, "", &holds);
        let project_manager = environment_choice::choose_for_project_manager(&its_places, None);
        let known = tools
            .iter()
            .any(|tool| has_levels(tool) && !store.tool_waits_for_a_yes(tool));
        tools
            .into_iter()
            .filter(|tool| {
                !store.tool_waits_for_a_yes(tool)
                    && hold_reset_after(&holds, tool, now).is_none()
                    && level_unavailable(tool, work.level).is_none()
                    && has_levels(tool) == known
                    && usable(tool)
            })
            .map(|tool| {
                let shared = model_at(&tool, Proficiency::Level3).is_some();
                Place {
                    room: model_at(&tool, work.level)
                        .and_then(|model| room(&tool, &model, kept_from_agents(shared))),
                    shared_with_project_manager: shared,
                    project_manager_is_here: project_manager
                        .is_some_and(|place| place.tool == tool),
                    // Faster speeds of Claude Code are paid; the plans of the
                    // others include theirs, or they have none.
                    gives_the_speed: !fast || tool == "codex",
                    tool,
                }
            })
            .collect()
    }

    /// The tool any of the project's agents starts this work with. Without
    /// known work nothing is asked about a level.
    ///
    /// Issue #7647 (SPEC #7007 items 82 and 243): a registered agent is not
    /// tied to a tool. When every environment is held, the first is kept so
    /// the wait names it.
    pub(super) fn agent_environment_tool(
        &self,
        store: &Store,
        work: Option<IssueWorkSettings>,
        fast: bool,
        mut usable: impl FnMut(&str) -> bool,
    ) -> Option<String> {
        let mut tools = self.environment_tools_in(Some(store))?;
        self.leave_out_what_waits_for_a_yes(store, &mut tools);
        let Some(work) = work else {
            return tools.into_iter().find(|tool| usable(tool));
        };
        let known = tools.iter().any(|tool| has_levels(tool));
        let places = self.places(store, tools.clone(), &work, fast, &mut usable);
        if let Some(place) =
            environment_choice::choose(&places, work.tool.as_deref(), work.left_at_limit.is_some())
        {
            return Some(place.tool.clone());
        }
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let holds = self.holds_by_account(store);
        tools.into_iter().find(|tool| {
            hold_reset_after(&holds, tool, now).is_some()
                && level_unavailable(tool, work.level).is_none()
                && has_levels(tool) == known
                && usable(tool)
        })
    }

    /// The environment this work would have started on without a limit, and
    /// the one it starts on; `None` when no limit moved it.
    pub(crate) fn environment_switch(
        &self,
        store: &Store,
        issue_number: u64,
        selected: &str,
    ) -> Option<(String, String)> {
        let work = self.work_to_start(Some(store), issue_number, None);
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let tools = self.environment_tools_in(Some(store))?;
        let holds = self.holds_by_account(store);
        let limited = |tool: &&String| {
            hold_reset_after(&holds, tool, now).is_some()
                && level_unavailable(tool, work.level).is_none()
        };
        let preferred = tools
            .iter()
            .filter(limited)
            .find(|tool| Some(*tool) == work.tool.as_ref())
            .or_else(|| tools.iter().find(limited))?;
        (preferred != selected).then(|| (preferred.clone(), selected.to_string()))
    }

    /// Why each of the project's tools cannot start this Issue now; empty when
    /// one can. The level is never changed instead.
    pub fn unavailable_tools_reason(&self, issue_number: u64) -> String {
        self.unavailable_tools_reason_with(issue_number, |_| false)
    }

    /// The same, where a tool with room may be signed out.
    pub fn unavailable_tools_reason_with(
        &self,
        issue_number: u64,
        signed_out: impl Fn(&str) -> bool,
    ) -> String {
        if let Err(error) = execution_environments::load_for_work() {
            return format!(
                "gwt cannot read its list of tools and accounts, {}: {error}. Repair the file, or \
                 move it away to start with an empty list",
                execution_environments::path().display()
            );
        }
        self.tools_for_issue(issue_number)
            .into_iter()
            .map(|(tool, reason)| {
                if !signed_out(&tool) {
                    return reason;
                }
                let name = gwt_agent::resolve_agent_id(&tool)
                    .map_or(tool.clone(), |agent| agent.display_name().to_string());
                Some(format!("{name} is signed out"))
            })
            .collect::<Option<Vec<_>>>()
            .map(|reasons| reasons.join("; "))
            .unwrap_or_default()
    }

    /// The project's tools in the order they are tried, each with why it
    /// cannot start this Issue now.
    pub fn tools_for_issue(&self, issue_number: u64) -> Vec<(String, Option<String>)> {
        let Ok(store) = execution_environments::load_for_work() else {
            return Vec::new();
        };
        let mut work = self.work_to_start(Some(&store), issue_number, None);
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let tools = self.environment_tools_in(Some(&store)).unwrap_or_else(|| {
            let agents = self.agent_roster.iter().flat_map(|roster| &roster.members);
            let agents = agents
                .filter(|member| member.implementation_eligible())
                .filter_map(|member| normalize_scheduler_provider(member.agent_id.as_deref()?));
            // Where only tools gwt no longer works with were saved, they say so.
            let mut saved = self.launch_profile_pool();
            if !saved
                .iter()
                .all(|profile| execution_environments::is_retired(&profile.agent_id))
            {
                saved.clear();
            }
            let retired = saved
                .iter()
                .filter_map(|profile| normalize_scheduler_provider(&profile.agent_id));
            let tools: BTreeSet<_> = agents.chain(retired).collect();
            tools.into_iter().collect()
        });
        if !work.level_decided {
            work.level = self.level_that_can_start(Some(&store), &tools, work.level);
        }
        let places = self.places(&store, tools.clone(), &work, false, |_| true);
        let used = store.used_by(self);
        let known = tools
            .iter()
            .any(|tool| has_levels(tool) && !used.tool_waits_for_a_yes(tool));
        let holds = self.holds_by_account(&store);
        let reason = |tool: &String| {
            let name = tool_name(tool);
            gwt_agent::resolve_agent_id(tool)
                .and_then(|agent| agent.retired_notice())
                .or_else(|| {
                    used.tool_waits_for_a_yes(tool)
                        .then(|| execution_environments::waits_for_a_yes_reason(tool))
                })
                .or_else(|| level_unavailable(tool, work.level))
                .or_else(|| {
                    (has_levels(tool) != known)
                        .then(|| format!("{name} chooses its own model, so its level is unknown"))
                })
                .or_else(|| {
                    let reset = hold_reset_after(&holds, tool, now)?;
                    Some(match reset == super::PROVIDER_QUOTA_UNKNOWN_RESET_AT {
                        true => format!("{name} {REFUSED_WITHOUT_A_TIME}"),
                        false => format!("{name} {AT_ITS_LIMIT} until {reset}"),
                    })
                })
                .or_else(|| {
                    let place = places.iter().find(|place| place.tool == *tool)?;
                    let room = place.room.filter(|_| !place.open())?;
                    let until = room
                        .resets_at
                        .map(|reset| format!(" until {}", reset.to_rfc3339()))
                        .unwrap_or_default();
                    Some(if room.left <= 0.0 {
                        format!("{name} {NOTHING_LEFT}{until}")
                    } else {
                        format!("{name} has {:.0}% {KEPT_FOR_THE_PM}{until}", room.left)
                    })
                })
        };
        tools
            .iter()
            .map(|tool| (tool.clone(), reason(tool)))
            .collect()
    }

    pub(crate) fn environment_allows_tool(&self, tool: &str) -> bool {
        execution_environments::load_for_work().is_ok_and(|store| {
            if self.environments_off.is_some() {
                let used = self.environment_tools_in(Some(&store));
                return used.is_some_and(|tools| tools.iter().any(|used| used == tool));
            }
            let id = self
                .execution_environments
                .iter()
                .find(|entry| entry.tool == tool)
                .map_or(tool, |entry| &entry.environment_id);
            !store.environment_was_deleted(id) && !store.tool_is_off(tool)
        })
    }

    /// Registered agents' saved candidates as they start now. The saved pool
    /// itself keeps each agent's registered tool.
    pub(super) fn agent_candidates_on_environment(
        &self,
        candidates: Vec<SchedulerLaunchProfile>,
        work: Option<IssueWorkSettings>,
        usable: impl Fn(&str) -> bool,
    ) -> Vec<SchedulerLaunchProfile> {
        let Ok(store) = execution_environments::load_for_work() else {
            return Vec::new();
        };
        let on_list = self.environment_tools_in(Some(&store)).is_some();
        let tool_for =
            |fast| self.agent_environment_tool(&store, work.clone(), fast, |tool| usable(tool));
        let (tool, fast_tool) = (tool_for(false), tool_for(true));
        let fast = |candidate: &SchedulerLaunchProfile| {
            self.agent_roster.iter().any(|roster| {
                roster.members.iter().any(|member| {
                    Some(&member.agent_member_id) == candidate.agent_member_id.as_ref()
                        && is_fast(&store, &self.project_crew.traits(member))
                })
            })
        };
        candidates
            .into_iter()
            .filter_map(|candidate| {
                let tool = if fast(&candidate) { &fast_tool } else { &tool };
                if let Some(tool) = tool {
                    return Some(candidate.on_tool(tool));
                }
                (!on_list
                    && !store.environment_was_deleted(&candidate.agent_id)
                    && work.as_ref().is_none_or(|work| {
                        level_unavailable(&candidate.agent_id, work.level).is_none()
                    }))
                .then_some(candidate)
            })
            .collect()
    }

    /// Issue #7771: resolve a registered member's launch as it would start.
    /// A saved project environment supplies the tool for every member.
    /// Projects without a list use the member's saved launch profile or a
    /// general launch profile for the member's registered tool.
    pub fn member_launch_candidate(
        &self,
        member_id: &str,
        issue_number: Option<u64>,
    ) -> Option<SchedulerLaunchProfile> {
        self.member_launch_candidate_with_tool_filter(member_id, issue_number, |_| true)
    }

    /// The same for work that a person starts by hand with `tool`, also where
    /// nothing starts on it by itself (tools-and-accounts FR-008).
    pub fn member_launch_candidate_by_hand(
        &self,
        member_id: &str,
        issue_number: Option<u64>,
        tool: &str,
    ) -> Option<SchedulerLaunchProfile> {
        let store = execution_environments::load_for_work().ok()?;
        self.member_candidate_from(
            &store.with_tool_chosen_by_hand(tool),
            member_id,
            issue_number,
            |candidate| candidate == tool,
        )
    }

    /// The same for the tools `usable` accepts. The Issue decides which of
    /// them has the model it needs; work without one starts undecided.
    pub fn member_launch_candidate_with_tool_filter(
        &self,
        member_id: &str,
        issue_number: Option<u64>,
        usable: impl Fn(&str) -> bool,
    ) -> Option<SchedulerLaunchProfile> {
        let store = execution_environments::load_for_work().ok()?;
        self.member_candidate_from(&store, member_id, issue_number, usable)
    }

    fn member_candidate_from(
        &self,
        store: &Store,
        member_id: &str,
        issue_number: Option<u64>,
        usable: impl Fn(&str) -> bool,
    ) -> Option<SchedulerLaunchProfile> {
        let pool = self.launch_profile_pool();
        let member = self
            .agent_roster
            .as_ref()?
            .members
            .iter()
            .find(|member| member.agent_member_id == member_id)?;
        let work = self.work_to_start(Some(store), issue_number.unwrap_or_default(), None);
        self.member_candidate_with_store(store, &pool, member, Some(work), usable)
    }

    pub(super) fn member_candidate_with_store(
        &self,
        store: &Store,
        pool: &[SchedulerLaunchProfile],
        member: &crate::agent_names::AgentMember,
        work: Option<IssueWorkSettings>,
        usable: impl FnMut(&str) -> bool,
    ) -> Option<SchedulerLaunchProfile> {
        let fast = is_fast(store, &self.project_crew.traits(member));
        if let Some(tool) = self.agent_environment_tool(store, work.clone(), fast, usable) {
            return Some(self.member_candidate_on_environment(
                pool,
                &member.agent_member_id,
                &tool,
            ));
        }
        if self.environment_tools_in(Some(store)).is_some() {
            return None;
        }
        self.legacy_member_candidate(pool, member, &levels_missing(work))
            .filter(|candidate| !store.environment_was_deleted(&candidate.agent_id))
    }

    /// The same for every one of `members`. Which environment starts the work
    /// does not depend on the agent, only on whether it works at a faster
    /// speed, so it is asked once and not for each of them (Issue #8121).
    pub(super) fn member_candidates_with_store<'members>(
        &self,
        store: &Store,
        pool: &[SchedulerLaunchProfile],
        members: impl Iterator<Item = &'members crate::agent_names::AgentMember>,
        work: Option<IssueWorkSettings>,
        environment_tool: impl Fn(bool) -> Option<String>,
    ) -> Vec<SchedulerLaunchProfile> {
        let on_list = self.environment_tools_in(Some(store)).is_some();
        let missing = levels_missing(work);
        let mut tools: [Option<Option<String>>; 2] = [None, None];
        members
            .filter_map(|member| {
                let fast = is_fast(store, &self.project_crew.traits(member));
                let tool = tools[usize::from(fast)].get_or_insert_with(|| environment_tool(fast));
                if let Some(tool) = tool {
                    return Some(self.member_candidate_on_environment(
                        pool,
                        &member.agent_member_id,
                        tool,
                    ));
                }
                if on_list {
                    return None;
                }
                self.legacy_member_candidate(pool, member, &missing)
                    .filter(|candidate| !store.environment_was_deleted(&candidate.agent_id))
            })
            .collect()
    }

    pub(super) fn legacy_member_profile<'pool>(
        pool: &'pool [SchedulerLaunchProfile],
        member: &crate::agent_names::AgentMember,
    ) -> Option<&'pool SchedulerLaunchProfile> {
        pool.iter()
            .find(|profile| profile.agent_member_id.as_deref() == Some(&member.agent_member_id))
            .or_else(|| {
                let tool = normalize_scheduler_provider(member.agent_id.as_deref()?)?;
                pool.iter().find(|profile| {
                    normalize_scheduler_provider(&profile.agent_id).as_ref() == Some(&tool)
                })
            })
    }

    pub(super) fn legacy_member_candidate(
        &self,
        pool: &[SchedulerLaunchProfile],
        member: &crate::agent_names::AgentMember,
        level_is_missing: &dyn Fn(&str) -> bool,
    ) -> Option<SchedulerLaunchProfile> {
        let profile = Self::legacy_member_profile(pool, member)?;
        let tool = member
            .agent_id
            .as_deref()
            .and_then(normalize_scheduler_provider);
        if normalize_scheduler_provider(&profile.agent_id) != tool {
            return None;
        }
        if level_is_missing(&profile.agent_id)
            || execution_environments::is_retired(&profile.agent_id)
        {
            return None;
        }
        let mut candidate = if profile
            .agent_member_id
            .as_ref()
            .is_some_and(|id| id != &member.agent_member_id)
        {
            // Another member's general profile authorizes the tool. Its
            // per-member launch settings stay with that member.
            self.default_member_candidate(&member.agent_member_id, &profile.agent_id)
        } else {
            profile.clone()
        };
        candidate.agent_member_id = Some(member.agent_member_id.clone());
        Some(candidate)
    }

    pub(super) fn member_candidate_on_environment(
        &self,
        pool: &[SchedulerLaunchProfile],
        member_id: &str,
        tool: &str,
    ) -> SchedulerLaunchProfile {
        let mut candidate = pool
            .iter()
            .find(|profile| profile.agent_member_id.as_deref() == Some(member_id))
            // A project that never saved a list keeps what its general
            // profile for the tool allows.
            .or_else(|| {
                pool.iter().find(|profile| {
                    self.execution_environments.is_empty()
                        && profile.agent_member_id.is_none()
                        && normalize_scheduler_provider(&profile.agent_id).as_deref() == Some(tool)
                })
            })
            .cloned()
            .map_or_else(
                || self.default_member_candidate(member_id, tool),
                |profile| profile.on_tool(tool),
            );
        candidate.agent_member_id = Some(member_id.to_string());
        candidate
    }

    fn default_member_candidate(&self, member_id: &str, tool: &str) -> SchedulerLaunchProfile {
        let mut candidate = environment_candidate(tool);
        if let Some(core) = self.agent_registry_profiles.get(member_id) {
            core.apply(&mut candidate);
        }
        candidate.on_tool(tool)
    }

    /// Issue #4777 AC-CAND6: a member leaving this project's launches hands
    /// its candidate over. A member of the same tool takes its place, so the
    /// tool the project starts does not change while one is left; otherwise
    /// the other candidates stay, and only an empty pool moves to another
    /// tool. Returns `false`, changing nothing, when nobody can take over.
    pub(crate) fn release_launch_candidate(&mut self, member_id: &str) -> bool {
        let mut pool = self.launch_profile_pool();
        let names = |profile: &SchedulerLaunchProfile, id: &str| {
            profile.agent_member_id.as_deref() == Some(id)
        };
        let Some(index) = pool.iter().position(|profile| names(profile, member_id)) else {
            return true;
        };
        let released = pool.remove(index);
        let tool = normalize_scheduler_provider(&released.agent_id);
        let others: Vec<(String, String)> = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter(|member| {
                member.agent_member_id != member_id && member.implementation_eligible()
            })
            .filter_map(|member| {
                let tool = normalize_scheduler_provider(member.agent_id.as_deref()?)?;
                Some((member.agent_member_id.clone(), tool))
            })
            .collect();
        let same_tool = || {
            others
                .iter()
                .filter(|(_, other)| Some(other) == tool.as_ref())
        };
        let listed = pool
            .iter()
            .position(|profile| same_tool().any(|(id, _)| names(profile, id)));
        if let Some(listed) = listed {
            let successor = pool.remove(listed);
            pool.insert(index.min(listed), successor);
        } else if let Some((id, tool)) = same_tool()
            .next()
            .or_else(|| others.first().filter(|_| pool.is_empty()))
        {
            let mut successor = released;
            if let Some(core) = self.agent_registry_profiles.get(id) {
                core.apply(&mut successor);
            }
            successor = successor.on_tool(tool);
            successor.agent_member_id = Some(id.clone());
            successor.prefer_for.clear();
            pool.insert(index, successor);
        }
        if pool.is_empty() {
            return false;
        }
        self.set_launch_profile_pool(pool);
        true
    }

    /// Give a project that never saved a launch list the tools of the accounts
    /// it uses, in their order and with each tool's own defaults: nobody is
    /// asked for them (work-slots FR-001). A saved list stays as it is.
    /// `false`, changing nothing, while no account can take work.
    pub fn fill_launch_profile_pool(&mut self) -> bool {
        if !self.launch_profile_pool().is_empty() {
            return true;
        }
        let tools = self.environment_tools().unwrap_or_default();
        if tools.is_empty() {
            return false;
        }
        self.set_launch_profile_pool(
            tools
                .iter()
                .map(|tool| environment_candidate(tool))
                .collect(),
        );
        true
    }

    /// Whether `tool` is one of the project's saved environments, which any
    /// registered agent may start a session with.
    pub fn environment_lists_tool(&self, tool: &str) -> bool {
        normalize_scheduler_provider(tool).is_some_and(|tool| {
            self.environment_tools()
                .is_some_and(|tools| tools.contains(&tool))
        })
    }

    /// The launch candidates as they start now. Registered agents start with
    /// the tools of the project's environments.
    pub fn effective_launch_profiles(&self) -> Vec<SchedulerLaunchProfile> {
        let pool = self.launch_profile_pool();
        if pool
            .first()
            .is_some_and(|profile| profile.agent_member_id.is_some())
        {
            return self.agent_candidates_on_environment(pool, None, |_| true);
        }
        pool
    }
}

impl SchedulerLaunchProfile {
    /// This candidate started with `tool`. Tuning saved for another tool does
    /// not carry over: the agent's traits and the environment's runtime
    /// options fill it in when the session starts.
    pub fn on_tool(mut self, tool: &str) -> Self {
        if normalize_scheduler_provider(&self.agent_id).as_deref() != Some(tool) {
            self.agent_id = tool.to_string();
            self.model = None;
            self.reasoning = None;
            self.version = None;
            self.fast_mode = false;
            self.codex_speed = Default::default();
        }
        self
    }
}

impl SchedulerState {
    /// Replace the project's available execution environments. The order is
    /// the priority; an empty list returns the project to its earlier choice.
    pub fn set_execution_environments(&mut self, list: Vec<ProjectExecutionEnvironment>) -> bool {
        let list = normalize_project_execution_environments(list);
        if self.execution_environments == list {
            return false;
        }
        self.execution_environments = list;
        true
    }

    /// What says which tools and accounts of this computer the project uses,
    /// and which of them wait for a limit.
    pub(super) fn environment_prefs(&self) -> SchedulerPrefs {
        SchedulerPrefs {
            execution_environments: self.execution_environments.clone(),
            environments_off: self.environments_off.clone(),
            sign_ins_off: self.sign_ins_off.clone(),
            environments_known: self.environments_known.clone(),
            provider_quota_holds: self.provider_quota_holds.clone(),
            ..SchedulerPrefs::default()
        }
    }

    /// Choose where the tasks that start from now on run.
    pub fn set_runs_on(&mut self, target: gwt_agent::LaunchRuntimeTarget) {
        self.runs_on = Some(target);
    }

    /// Replace what the project uses of this computer. Its Docker values stay.
    /// A tool that waits for its limit goes on once the project uses another
    /// account of it that is not turned off (tools-and-accounts FR-031).
    pub fn set_environment_choice(&mut self, choice: ProjectEnvironmentChoice) {
        let store = (!self.provider_quota_holds.is_empty())
            .then(execution_environments::load_for_work)
            .and_then(Result::ok);
        let used = |monitor: &Self| {
            store.as_ref().map_or_else(Vec::new, |store| {
                store.accounts_of_project(&monitor.prefs())
            })
        };
        let before = used(self);
        self.environments_off = choice.off;
        self.sign_ins_off = choice.sign_ins_off;
        self.environments_known = choice.known;
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis();
        for id in used(self) {
            let account = store.as_ref().and_then(|store| store.account(&id));
            let Some(tool) = account
                .filter(|_| !before.contains(&id))
                .filter(|_| {
                    !store
                        .as_ref()
                        .is_some_and(|store| store.accounts_off.contains(&id))
                })
                .map(|account| account.tool.clone())
            else {
                continue;
            };
            if self.provider_quota_holds.contains_key(&tool) {
                self.clear_provider_quota_hold(&tool, "The project uses another account", &now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-11-20T00:00:00Z";
    const LATER: &str = "2999-01-01T00:00:00Z";

    fn candidate(agent_id: &str, member: Option<&str>) -> SchedulerLaunchProfile {
        SchedulerLaunchProfile {
            agent_member_id: member.map(str::to_string),
            model: Some(format!("{agent_id}-model")),
            ..environment_candidate(agent_id)
        }
    }

    fn listed(entries: &[(&str, &str)]) -> Vec<ProjectExecutionEnvironment> {
        entries
            .iter()
            .map(|(environment_id, tool)| ProjectExecutionEnvironment {
                environment_id: environment_id.to_string(),
                tool: tool.to_string(),
                ..Default::default()
            })
            .collect()
    }

    fn tools(profiles: &[SchedulerLaunchProfile]) -> Vec<&str> {
        profiles
            .iter()
            .map(|profile| profile.agent_id.as_str())
            .collect()
    }

    fn pick(prefs: &SchedulerPrefs, issue_number: u64) -> Option<String> {
        let pool = prefs.registered_launch_profiles_for_issue(issue_number);
        let selection = select_launch_profile(
            &pool,
            &prefs.launch_admission_provider_quota_holds(),
            None,
            NOW,
        );
        selection.selected.map(|index| pool[index].agent_id.clone())
    }

    fn roster_prefs() -> SchedulerPrefs {
        let member = |id: &str, tool: &str| {
            serde_json::json!({
                "agent_member_id": id, "agent_id": tool, "name": id,
                "enabled": true, "created_at": NOW,
            })
        };
        let mut prefs = SchedulerPrefs {
            agent_roster: Some(
                serde_json::from_value(serde_json::json!({
                    "schema_version": 1, "revision": 1,
                    "members": [member("m-claude", "claude"), member("m-codex", "codex")],
                }))
                .unwrap(),
            ),
            ..SchedulerPrefs::default()
        };
        prefs.set_launch_profile_pool(vec![
            candidate("claude", Some("m-claude")),
            candidate("codex", Some("m-codex")),
        ]);
        prefs
    }

    #[test]
    fn a_project_that_never_saved_a_list_chooses_as_before() {
        let mut prefs = SchedulerPrefs::default();
        prefs.set_launch_profile_pool(vec![candidate("codex", None), candidate("claude", None)]);
        let before = prefs.registered_launch_profiles_for_issue(42);

        assert_eq!(tools(&before), ["codex", "claude"]);
        assert_eq!(prefs.current_launch_tools(), ["codex", "claude"]);
        // Saving the list a project already shows changes nothing.
        prefs.execution_environments = listed(&[("codex", "codex"), ("claude", "claude")]);
        assert_eq!(prefs.registered_launch_profiles_for_issue(42), before);
    }

    /// Issue #4777 AC-CAND2 and AC-CAND3: a saved "Prefer for" changes neither
    /// the tools a project shows before it saves a list nor the ones it starts.
    #[test]
    fn a_saved_prefer_for_changes_no_launch_of_a_project_without_a_list() {
        let prefer = |mut profile: SchedulerLaunchProfile| {
            profile.prefer_for = vec!["kind:spec".into()];
            profile
        };
        let mut prefs = SchedulerPrefs::default();
        prefs.set_launch_profile_pool(vec![
            candidate("codex", None),
            prefer(candidate("claude", None)),
        ]);
        assert_eq!(prefs.current_launch_tools(), ["codex", "claude"]);
        assert_eq!(pick(&prefs, 42).as_deref(), Some("codex"));
        // The list made from what the project starts today starts the same tool.
        prefs.execution_environments = listed(&[("codex", "codex"), ("claude", "claude")]);
        assert_eq!(pick(&prefs, 42).as_deref(), Some("codex"));

        // Another member of the same tool shares a candidate that has one.
        let mut prefs = roster_prefs();
        prefs.set_launch_profile_pool(vec![prefer(candidate("codex", Some("m-gone")))]);
        assert_eq!(
            prefs
                .member_launch_candidate("m-codex", None)
                .and_then(|profile| profile.agent_member_id)
                .as_deref(),
            Some("m-codex")
        );
    }

    /// Issue #4777 AC-CAND6: a member leaving the project hands its candidate
    /// over, so the tool the project starts stays the same while it can.
    #[test]
    fn a_released_candidate_goes_to_a_member_of_the_same_tool() {
        let ids = |prefs: &SchedulerPrefs| -> Vec<(String, String)> {
            prefs
                .launch_profile_pool()
                .into_iter()
                .map(|profile| (profile.agent_member_id.unwrap(), profile.agent_id))
                .collect()
        };
        let pair = |id: &str, tool: &str| (id.to_string(), tool.to_string());
        let add = |prefs: &mut SchedulerPrefs, id: &str, tool: &str| {
            let roster = prefs.agent_roster.as_mut().unwrap();
            let mut member = roster.members[0].clone();
            member.agent_member_id = id.into();
            member.agent_id = Some(tool.into());
            roster.members.push(member);
        };

        // A member outside the pool takes the place, with the project's choices.
        let mut prefs = roster_prefs();
        add(&mut prefs, "m-claude-2", "claude");
        let mut pool = prefs.launch_profile_pool();
        pool[0].docker_service = Some("dev".into());
        prefs.set_launch_profile_pool(pool);
        assert!(prefs.release_launch_candidate("m-claude"));
        assert_eq!(
            ids(&prefs),
            [pair("m-claude-2", "claude"), pair("m-codex", "codex")]
        );
        assert_eq!(
            prefs.launch_profile_pool()[0].docker_service.as_deref(),
            Some("dev")
        );

        // One already in the pool moves up instead of being listed twice.
        let mut prefs = roster_prefs();
        add(&mut prefs, "m-claude-2", "claude");
        let mut pool = prefs.launch_profile_pool();
        pool.push(candidate("claude", Some("m-claude-2")));
        prefs.set_launch_profile_pool(pool);
        assert!(prefs.release_launch_candidate("m-claude"));
        assert_eq!(
            ids(&prefs),
            [pair("m-claude-2", "claude"), pair("m-codex", "codex")]
        );

        // Nobody shares the tool: the other candidates remain.
        let mut prefs = roster_prefs();
        assert!(prefs.release_launch_candidate("m-claude"));
        assert_eq!(ids(&prefs), [pair("m-codex", "codex")]);
        // The last candidate goes to a member of another tool.
        assert!(prefs.release_launch_candidate("m-codex"));
        assert_eq!(ids(&prefs), [pair("m-claude", "claude")]);
        // Nobody else is left to start work.
        prefs
            .agent_roster
            .as_mut()
            .unwrap()
            .members
            .retain(|member| member.agent_member_id == "m-claude");
        let before = prefs.launch_profile_pool();
        assert!(!prefs.release_launch_candidate("m-claude"));
        assert_eq!(prefs.launch_profile_pool(), before);
    }

    #[test]
    fn the_list_order_is_the_priority_and_an_unlisted_tool_is_not_used() {
        let mut prefs = SchedulerPrefs::default();
        prefs.set_launch_profile_pool(vec![candidate("codex", None), candidate("claude", None)]);

        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        assert_eq!(pick(&prefs, 42).as_deref(), Some("claude"));

        prefs.execution_environments = listed(&[("codex", "codex")]);
        assert_eq!(
            tools(&prefs.registered_launch_profiles_for_issue(42)),
            ["codex"]
        );
    }

    #[test]
    fn an_environment_that_cannot_be_used_is_skipped_for_the_next_one() {
        let mut prefs = SchedulerPrefs::default();
        prefs.set_launch_profile_pool(vec![candidate("claude", None)]);
        // Grok Build has no saved candidate; the list alone makes it usable.
        prefs.execution_environments =
            listed(&[("claude", "claude"), ("codex", "codex"), ("grok", "grok")]);
        assert_eq!(pick(&prefs, 42).as_deref(), Some("claude"));

        prefs
            .provider_quota_holds
            .insert("claude".into(), LATER.into());
        assert_eq!(pick(&prefs, 42).as_deref(), Some("codex"));

        prefs
            .provider_quota_holds
            .insert("codex".into(), LATER.into());
        assert_eq!(pick(&prefs, 42).as_deref(), Some("grok"));
        let pool = prefs.registered_launch_profiles_for_issue(42);
        assert_eq!(pool[0].model.as_deref(), Some("claude-model"));
        assert_eq!(pool[2], environment_candidate("grok"));

        prefs
            .provider_quota_holds
            .insert("grok".into(), LATER.into());
        assert_eq!(pick(&prefs, 42), None, "every environment is held");
    }

    /// The machine's definitions with an account for each of `tools`, and a
    /// Codex model list that holds `codex_models`.
    fn machine(
        home: &tempfile::TempDir,
        tools: &[&str],
        codex_models: &[&str],
    ) -> (gwt_core::test_support::ScopedGwtHome, impl Drop) {
        let scoped = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let catalog = home.path().join("models_cache.json");
        let models: Vec<_> = codex_models
            .iter()
            .map(|slug| serde_json::json!({"slug": slug, "visibility": "list"}))
            .collect();
        std::fs::write(&catalog, serde_json::json!({"models": models}).to_string()).unwrap();
        let catalog = crate::launch_wizard::codex_models::test_override::set(catalog);
        execution_environments::mutate(|store| {
            for tool in tools {
                store.register_account(tool);
            }
            Ok(())
        })
        .unwrap();
        (scoped, catalog)
    }

    /// A list gwt cannot read is not "the agent's fixed tool is unavailable".
    #[test]
    fn an_unreadable_tool_list_is_named_as_the_reason() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude"], &[]);
        let prefs = roster_prefs();
        assert_eq!(prefs.unavailable_tools_reason(1), "");
        std::fs::write(execution_environments::path(), "{broken").unwrap();
        let reason = prefs.unavailable_tools_reason(1);
        assert!(
            reason.starts_with("gwt cannot read its list of tools and accounts, ")
                && reason.contains("Repair the file"),
            "{reason}"
        );
    }

    fn decide(prefs: &mut SchedulerPrefs, issue: u64, change: serde_json::Value) {
        let change = serde_json::from_value(change).unwrap();
        prefs
            .set_issue_work_settings(issue, change, WorkSettingsAuthor::Pm)
            .unwrap();
    }

    fn started(
        prefs: &SchedulerPrefs,
        member: &str,
        issue: u64,
    ) -> Option<(String, Option<String>, Option<String>)> {
        let candidate = prefs.member_launch_candidate(member, Some(issue))?;
        let started = execution_environments::candidate_as_started(prefs, candidate, Some(issue));
        Some((started.agent_id, started.model, started.reasoning))
    }

    fn of(
        tool: &str,
        model: &str,
        reasoning: &str,
    ) -> Option<(String, Option<String>, Option<String>)> {
        Some((tool.into(), Some(model.into()), Some(reasoning.into())))
    }

    /// Issue #9052 (agent-presets AC-019, AC-021, launch-resolver AC-013): the
    /// Issue decides, whoever takes it and whatever is saved on the agent.
    #[test]
    fn the_issue_decides_the_model_and_reasoning_not_the_agent() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &[]);
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        let saved = serde_json::json!({
            "proficiency": "level_1", "preset_kind": "design", "reasoning_level": "max",
            "speed": "fastest", "personality": "Checks twice.",
        });
        for member in &mut prefs.agent_roster.as_mut().unwrap().members {
            member.traits = serde_json::from_value(saved.clone()).unwrap();
        }
        decide(
            &mut prefs,
            1,
            serde_json::json!({"kind": "design", "level": "level_2"}),
        );
        decide(
            &mut prefs,
            2,
            serde_json::json!({"kind": "implementation", "level": "level_1"}),
        );
        decide(&mut prefs, 3, serde_json::json!({"reasoning": "low"}));

        for member in ["m-claude", "m-codex"] {
            assert_eq!(started(&prefs, member, 1), of("claude", "opus", "high"));
            assert_eq!(started(&prefs, member, 2), of("claude", "sonnet", "medium"));
            assert_eq!(started(&prefs, member, 3), of("claude", "opus", "low"));
            assert_eq!(
                started(&prefs, member, 4),
                of("claude", "opus", "medium"),
                "nobody decided"
            );
        }
        // What was saved stays with the agent.
        let member = &prefs.agent_roster.as_ref().unwrap().members[0];
        assert_eq!(serde_json::to_value(&member.traits).unwrap(), saved);
    }

    /// Issue #8121: a long roster does not ask again, for each of its agents,
    /// which environment can start the work.
    #[test]
    fn the_environment_of_an_issue_is_looked_up_once_for_the_whole_roster() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &["gpt-8-sol"]);
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        let members = &mut prefs.agent_roster.as_mut().unwrap().members;
        for number in 0..40 {
            let mut member = members[0].clone();
            member.agent_member_id = format!("m-{number}");
            if number % 2 == 0 {
                member.traits =
                    serde_json::from_value(serde_json::json!({"speed": "fastest"})).unwrap();
            }
            members.push(member);
        }
        let members = members.clone();
        let asked = std::cell::Cell::new(0);
        let usable = |tool: &str| {
            asked.set(asked.get() + 1);
            tool == "codex"
        };
        let candidates = prefs.registered_launch_profiles_with_tool_filter(1, usable);
        let asked = asked.get();
        assert!(
            asked <= 8,
            "asked {asked} times for {} agents",
            members.len()
        );
        let one_by_one: Vec<_> = members
            .iter()
            .filter_map(|member| {
                prefs.member_launch_candidate_with_tool_filter(
                    &member.agent_member_id,
                    Some(1),
                    |tool| tool == "codex",
                )
            })
            .collect();
        assert_eq!(candidates.len(), members.len());
        assert_eq!(candidates, one_by_one);

        // A pass over many Issues shares what it looked up only between the
        // ones that ask for the same work.
        decide(&mut prefs, 2, serde_json::json!({"level": "level_2"}));
        decide(&mut prefs, 3, serde_json::json!({"tool": "codex"}));
        decide(&mut prefs, 5, serde_json::json!({"level": "level_1"}));
        let lookups = EnvironmentLookups::default();
        for issue in [1, 2, 3, 4, 5, 2, 1] {
            assert_eq!(
                prefs.registered_launch_profiles_in(&lookups, issue),
                prefs.registered_launch_profiles_for_issue(issue),
                "Issue #{issue}"
            );
        }
        assert_eq!(lookups.works.borrow().len(), 4);
    }

    /// launch-resolver AC-014: a limit moves the Issue to the same level on
    /// the next tool, and no level ever stands in for another.
    #[test]
    fn a_tool_that_cannot_start_the_level_is_passed_over_and_the_level_never_changes() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &["gpt-8-sol"]);
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        decide(&mut prefs, 1, serde_json::json!({"level": "level_2"}));
        decide(&mut prefs, 2, serde_json::json!({"level": "level_3"}));
        assert_eq!(
            started(&prefs, "m-codex", 1),
            of("claude", "opus", "medium")
        );

        prefs
            .provider_quota_holds
            .insert("claude".into(), LATER.into());
        let next = started(&prefs, "m-claude", 1).unwrap();
        assert_eq!(
            (next.0.as_str(), next.1.as_deref()),
            ("codex", Some("gpt-8-sol"))
        );
        assert_eq!(prefs.unavailable_tools_reason(1), "");
        assert_eq!(pick(&prefs, 1).as_deref(), Some("codex"));

        // Codex lists no Level 3 model, so that Issue waits for the limit.
        assert_eq!(pick(&prefs, 2), None);
        let reason = prefs.unavailable_tools_reason(2);
        assert!(
            reason.contains("Claude Code is at its usage limit until 2999"),
            "{reason}"
        );
        assert!(
            reason.contains("Codex lists no astra model, which Level 3 needs"),
            "{reason}"
        );
        prefs.provider_quota_holds.clear();
        assert_eq!(pick(&prefs, 2).as_deref(), Some("claude"));

        prefs.execution_environments = listed(&[("codex", "codex")]);
        assert!(prefs.registered_launch_profiles_for_issue(2).is_empty());
    }

    /// tools-and-accounts AC-047 and AC-051, launch-resolver AC-025: a
    /// key of another company takes over at a limit like the next tool, in the
    /// order of the account list, with a model of the level.
    #[test]
    fn a_key_of_another_company_takes_over_at_a_limit_in_the_order_of_the_list() {
        use execution_environments::companies::tests::computer_with;
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &["gpt-6.1-terra"]);
        let key = "model-server-plan";
        let _keys = computer_with(&home, &["claude", "codex"], &[(key, "zai", true)]);
        let order = |ids: [&str; 3]| {
            execution_environments::set_account_order(&ids.map(str::to_string)).unwrap();
        };
        order(["claude", key, "codex"]);
        let mut prefs = roster_prefs();
        decide(&mut prefs, 1, serde_json::json!({"level": "level_1"}));
        decide(&mut prefs, 2, serde_json::json!({"level": "level_2"}));
        assert_eq!(prefs.tools_for_issue(1).len(), 3);
        assert_eq!(pick(&prefs, 1).as_deref(), Some("claude"));

        let hold = |prefs: &mut SchedulerPrefs, tool: &str| {
            prefs.provider_quota_holds.insert(tool.into(), LATER.into());
        };
        hold(&mut prefs, "claude");
        // Claude Code runs on the key, and its model says whose it is.
        let next = started(&prefs, "m-claude", 1).unwrap();
        assert_eq!(
            (next.0.as_str(), next.1.as_deref()),
            ("claude", Some("glm-5.4"))
        );
        assert_eq!(pick(&prefs, 1).as_deref(), Some("company-zai"));
        // The level never changes: GLM has no model of Level 2 in the table.
        let reason = prefs.unavailable_tools_reason(2);
        assert!(
            reason.contains("Z.ai GLM offers no Level 2 model"),
            "{reason}"
        );

        order(["claude", "codex", key]);
        assert_eq!(pick(&prefs, 1).as_deref(), Some("codex"));
        hold(&mut prefs, "codex");
        assert_eq!(pick(&prefs, 1).as_deref(), Some("company-zai"));
        hold(&mut prefs, "company-zai");
        assert_eq!(pick(&prefs, 1), None, "every tool is at its limit");
        assert_eq!(pick(&prefs, 2), None);
        let reason = prefs.unavailable_tools_reason(1);
        assert!(
            reason.contains("Z.ai GLM is at its usage limit"),
            "{reason}"
        );
        prefs.provider_quota_holds.remove("claude");
        assert_eq!(
            pick(&prefs, 1).as_deref(),
            Some("claude"),
            "it has room again"
        );

        // Turned off, or not chosen by the project, it gets nothing.
        prefs.provider_quota_holds.remove("company-zai");
        hold(&mut prefs, "claude");
        execution_environments::set_account_used(key, false).unwrap();
        assert_eq!(pick(&prefs, 1), None);
        execution_environments::set_account_used(key, true).unwrap();
        assert_eq!(pick(&prefs, 1).as_deref(), Some("company-zai"));
        let choose = |prefs: &mut SchedulerPrefs, ids: [&str; 2]| {
            let ids = ids.map(str::to_string).into_iter().collect();
            let choice = ProjectEnvironmentChoice::of_accounts(Some(ids));
            prefs.environments_off = choice.off;
            prefs.sign_ins_off = choice.sign_ins_off;
            prefs.environments_known = choice.known;
        };
        choose(&mut prefs, ["claude", "codex"]);
        assert_eq!(pick(&prefs, 1), None);
        choose(&mut prefs, ["claude", key]);
        assert_eq!(pick(&prefs, 1).as_deref(), Some("company-zai"));
    }

    /// launch-resolver AC-026: a tool is a candidate where it has a model of the
    /// level, whatever its name and whoever else is at a limit.
    #[test]
    fn glm_and_grok_take_work_of_their_level_like_claude_and_codex() {
        use execution_environments::companies::tests::computer_with;
        let home = tempfile::tempdir().unwrap();
        let tools = ["claude", "codex", "grok"];
        let _machine = machine(&home, &tools, &["gpt-6.1-terra", "gpt-6.1-sol"]);
        let _keys = computer_with(&home, &tools, &[("model-server-plan", "zai", true)]);
        let mut prefs = roster_prefs();
        for (issue, level) in [(1, "level_1"), (2, "level_2")] {
            decide(&mut prefs, issue, serde_json::json!({ "level": level }));
        }
        let all = ["claude", "codex", "grok", "company-zai"];
        let only = |prefs: &mut SchedulerPrefs, open: &[&str]| {
            let held = all.iter().filter(|tool| !open.contains(tool));
            prefs.provider_quota_holds = held
                .map(|tool| (tool.to_string(), LATER.to_string()))
                .collect();
        };
        for tool in all {
            only(&mut prefs, &[tool]);
            assert_eq!(pick(&prefs, 1).as_deref(), Some(tool));
        }
        // Level 2 waits for a tool that has such a model.
        only(&mut prefs, &["grok", "company-zai"]);
        assert_eq!(pick(&prefs, 2), None);
        only(&mut prefs, &["codex", "grok", "company-zai"]);
        assert_eq!(pick(&prefs, 2).as_deref(), Some("codex"));
    }

    /// tools-and-accounts FR-042: work saved for later goes on with the key it
    /// ran on, which Claude Code by its own account cannot continue.
    #[test]
    fn work_saved_on_the_key_of_another_company_goes_on_there() {
        use execution_environments::companies::tests::computer_with;
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &[]);
        let key = ("model-server-plan", "zai", true);
        let _keys = computer_with(&home, &["claude", "codex"], &[key]);
        let mut prefs = roster_prefs();
        let mut intent: AgentSwitchIntent = serde_json::from_value(serde_json::json!({
            "request": {"operation_id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "member_id": "m-claude", "expected_roster_revision": 1,
                "disposition": "save_and_return"},
            "source": {"assignment": {"reservation_id": "old", "issue_number": 1,
                    "host_id": crate::process::current_hostname(), "host_pid": 1},
                "window_id": "window", "claim_id": "claim",
                "confirmation": {"window_id": "window", "confirmed_at": NOW}},
            "stage": "returned",
        }))
        .unwrap();
        let mut on = |tool: &str| {
            intent.source_agent_id = Some(tool.into());
            let id = intent.request.operation_id.clone();
            prefs.agent_switch_intents = [(id, intent.clone())].into();
            pick(&prefs, 1)
        };
        assert_eq!(on("company-zai").as_deref(), Some("company-zai"));
        assert_eq!(on("claude").as_deref(), Some("claude"));
    }

    /// launch-resolver FR-024: only the work that the limit stopped follows the
    /// list. New work still goes where the most is left.
    #[test]
    fn work_remembers_the_limit_it_left_while_that_limit_holds() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &[]);
        let store = execution_environments::load().unwrap();
        let mut state = SchedulerState::with_prefs(SchedulerConfig::default(), roster_prefs());
        state.hold_provider_usage_limit_core(1, Some("claude"), None, Some(LATER), None, NOW);
        let left = |prefs: &SchedulerPrefs, issue| {
            prefs.work_to_start(Some(&store), issue, None).left_at_limit
        };
        let mut prefs = state.prefs();
        assert_eq!(left(&prefs, 1).as_deref(), Some("claude"));
        assert_eq!(left(&prefs, 2), None);
        // The next launch clears the hold of the Issue, not where it came from.
        state.clear_retry_hold(1);
        assert_eq!(left(&state.prefs(), 1).as_deref(), Some("claude"));
        prefs.provider_quota_holds.clear();
        assert_eq!(left(&prefs, 1), None, "the limit is over");
    }

    /// launch-resolver FR-016: the machine has one order. A project says which
    /// environments it uses, and nothing about an agent changes either.
    #[test]
    fn projects_try_the_environments_they_use_in_the_machines_order() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(
            &home,
            &["claude", "codex", "grok"],
            &["gpt-8-astra", "gpt-8-sol"],
        );
        let order = |ids: &[&str]| {
            let ids: Vec<_> = ids.iter().map(|id| id.to_string()).collect();
            execution_environments::mutate(|store| {
                store
                    .set_pm_list(&ids)
                    .map_err(|refusal| std::io::Error::other(refusal.to_string()))
            })
            .unwrap();
        };
        let tools_for = |prefs: &SchedulerPrefs| {
            tools(&prefs.registered_launch_profiles_for_issue(1))
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        // Never saved a list: every environment of the machine is used.
        let mut prefs = roster_prefs();
        assert_eq!(tools_for(&prefs), ["claude", "claude"]);
        order(&["codex"]);
        assert_eq!(tools_for(&prefs), ["codex", "codex"]);
        prefs
            .provider_quota_holds
            .insert("codex".into(), LATER.into());
        assert_eq!(tools_for(&prefs), ["claude", "claude"]);
        let switched = |prefs: &SchedulerPrefs, selected: &str| {
            prefs.environment_switch(&execution_environments::load().unwrap(), 1, selected)
        };
        assert_eq!(
            switched(&prefs, "claude"),
            Some(("codex".into(), "claude".into()))
        );
        // The queue is held only while every one of those tools is.
        let held = |prefs: &SchedulerPrefs| {
            let mut prefs = prefs.clone();
            prefs.set_launch_profile_pool(vec![candidate("codex", Some("m-codex"))]);
            SchedulerState::with_prefs(SchedulerConfig::default(), prefs)
                .provider_quota_hold_at(NOW)
                .is_some()
        };
        assert!(!held(&prefs));
        for tool in ["claude", "grok"] {
            prefs.provider_quota_holds.insert(tool.into(), LATER.into());
        }
        assert_eq!(pick(&prefs, 1), None);
        assert!(held(&prefs));
        prefs.provider_quota_holds.clear();
        assert_eq!(switched(&prefs, "claude"), None, "no limit moved it");

        // A project's list chooses among them and does not order them.
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        assert_eq!(tools_for(&prefs), ["codex", "codex"]);
        prefs.execution_environments = listed(&[("claude", "claude")]);
        assert_eq!(tools_for(&prefs), ["claude", "claude"]);
    }

    /// launch-resolver FR-019 to FR-021, AC-018 to AC-020.
    #[test]
    fn work_starts_where_its_model_has_room_and_leaves_the_project_managers_share() {
        use gwt_core::usage::{snapshot_store, ProviderUsage, UsageState, UsageWindow, WindowKind};
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &["gpt-8-astra", "gpt-8-sol"]);
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let used = |claude: &[(WindowKind, f32)], codex: &[(WindowKind, f32)]| {
            let reset = gwt_core::timestamp::UtcTimestamp::parse_rfc3339(LATER);
            let rows = [
                (gwt_core::usage::UsageProvider::ClaudeCode, claude),
                (gwt_core::usage::UsageProvider::Codex, codex),
            ]
            .map(|(provider, windows)| ProviderUsage {
                windows: windows
                    .iter()
                    .map(|(kind, used)| UsageWindow::new(*kind, *used, reset))
                    .collect(),
                ..ProviderUsage::degraded(provider, UsageState::Ok)
            });
            snapshot_store::write_provider_usage_snapshot(
                &snapshot_store::provider_usage_snapshot_path(),
                &rows,
                now,
            )
            .unwrap();
        };
        let mut prefs = roster_prefs();
        decide(&mut prefs, 1, serde_json::json!({"level": "level_3"}));
        decide(&mut prefs, 2, serde_json::json!({"level": "level_2"}));
        decide(
            &mut prefs,
            3,
            serde_json::json!({"level": "level_2", "tool": "claude"}),
        );
        let chosen =
            |prefs: &SchedulerPrefs| [1, 2, 3].map(|issue| pick(prefs, issue).unwrap_or_default());
        use WindowKind::{FableWeekly, Weekly};
        used(&[(Weekly, 60.0)], &[(Weekly, 10.0)]);
        assert_eq!(chosen(&prefs), ["codex", "codex", "claude"]);
        // Fable has a limit of its own: only Level 3 leaves Claude Code.
        used(&[(Weekly, 10.0), (FableWeekly, 100.0)], &[(Weekly, 60.0)]);
        assert_eq!(chosen(&prefs), ["codex", "claude", "claude"]);
        // Below the share, new work waits although something is left.
        used(&[(Weekly, 85.0)], &[(Weekly, 85.5)]);
        assert_eq!(chosen(&prefs), ["", "", ""]);
        let reason = prefs.unavailable_tools_reason(2);
        assert!(
            reason.contains("Claude Code has 15% left, which is kept for the Project Manager"),
            "{reason}"
        );
        used(&[(Weekly, 85.0)], &[(Weekly, 70.0)]);
        assert_eq!(chosen(&prefs), ["codex", "codex", "codex"]);
        assert_eq!(prefs.unavailable_tools_reason(3), "");
    }

    /// tools-and-accounts FR-008 and AC-008: a used-up plan is no permission to
    /// go on where each request is paid for.
    #[test]
    fn a_used_up_plan_waits_instead_of_moving_to_a_sign_in_that_is_paid_by_use() {
        use gwt_core::usage::{snapshot_store, ProviderUsage, UsageState, UsageWindow, WindowKind};
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &["gpt-8-astra", "gpt-8-sol"]);
        execution_environments::mutate(|store| {
            store.was_signed_in("claude");
            Ok(())
        })
        .unwrap();
        // A sample, not a key anybody could use.
        let codex = home.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        std::fs::write(codex.join("auth.json"), by_key).unwrap();
        let used = |percent: f32| {
            let reset = gwt_core::timestamp::UtcTimestamp::parse_rfc3339(LATER);
            let row = ProviderUsage {
                windows: vec![UsageWindow::new(WindowKind::Weekly, percent, reset)],
                ..ProviderUsage::degraded(
                    gwt_core::usage::UsageProvider::ClaudeCode,
                    UsageState::Ok,
                )
            };
            let path = snapshot_store::provider_usage_snapshot_path();
            let now = gwt_core::timestamp::UtcTimestamp::now();
            snapshot_store::write_provider_usage_snapshot(&path, &[row], now).unwrap();
        };
        let project_manager = |prefs: &SchedulerPrefs| {
            let store = execution_environments::load().unwrap().used_by(prefs);
            let holds = &prefs.provider_quota_holds;
            let places = crate::pm_registry::project_manager_places(&store, "claude", holds);
            environment_choice::choose_for_project_manager(&places, None)
                .map(|place| place.tool.clone())
                .unwrap_or_default()
        };
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        decide(&mut prefs, 1, serde_json::json!({"level": "level_2"}));
        used(10.0);
        assert_eq!(pick(&prefs, 1).as_deref(), Some("claude"));
        assert_eq!(project_manager(&prefs), "claude");

        used(100.0);
        let seen = (pick(&prefs, 1), project_manager(&prefs));
        assert_eq!(seen, (None, "claude".to_string()), "both wait for the plan");
        let reason = prefs.unavailable_tools_reason(1);
        assert!(
            reason.contains("Claude Code has nothing left")
                && reason.contains("Codex is billed for each use"),
            "{reason}"
        );

        // A review looks for another tool than the one that did the work, and
        // a project without agents of its own takes the tools as they are.
        let other_eyes = |prefs: &SchedulerPrefs| {
            let store = execution_environments::load().unwrap();
            let work = prefs.work_to_start(Some(&store), 1, None);
            prefs.agent_environment_tool(&store, Some(work), false, |tool| tool != "claude")
        };
        used(10.0);
        assert_eq!(other_eyes(&prefs), None);
        assert_eq!(
            tools(&prefs.environment_candidates(vec![candidate("claude", None)])),
            ["claude"]
        );
        // A person may choose it for one task.
        let by_hand = prefs.member_launch_candidate_by_hand("m-claude", Some(1), "codex");
        assert_eq!(
            by_hand.map(|started| started.agent_id).as_deref(),
            Some("codex")
        );
        assert_eq!(other_eyes(&prefs), None, "and it stays with that");
        used(100.0);

        // Chosen by the person: it goes on as before.
        execution_environments::set_account_used("codex", true).unwrap();
        assert_eq!(pick(&prefs, 1).as_deref(), Some("codex"));
        assert_eq!(project_manager(&prefs), "codex");
        assert_eq!(other_eyes(&prefs).as_deref(), Some("codex"));
        assert_eq!(prefs.unavailable_tools_reason(1), "");
        used(10.0);
        assert_eq!(pick(&prefs, 1).as_deref(), Some("claude"));
    }

    /// tools-and-accounts FR-050 to FR-052: Google's models take the work of
    /// their level like any other, once the person uses that account.
    #[test]
    fn google_takes_work_of_its_level_and_waits_at_its_limit() {
        use gwt_core::usage::{snapshot_store, ProviderUsage, UsageProvider, UsageState};
        use gwt_core::usage::{UsageWindow, WindowKind};
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["agy"], &[]);
        crate::antigravity_cli::tests::signed_in_with(&["gemini-4-hydrogen-high"]);
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("agy", "agy")]);
        for (issue, level) in [(1, "level_2"), (2, "level_3")] {
            decide(&mut prefs, issue, serde_json::json!({ "level": level }));
        }
        assert_eq!(pick(&prefs, 1), None, "an update alone starts nothing");
        let reason = prefs.unavailable_tools_reason(1);
        assert!(reason.contains("signed in outside gwt"), "{reason}");

        execution_environments::set_account_used("agy", true).unwrap();
        assert_eq!(pick(&prefs, 1).as_deref(), Some("agy"));
        assert_eq!(pick(&prefs, 2), None, "the plan has no model of level 3");

        let row = ProviderUsage {
            windows: vec![UsageWindow::new(
                WindowKind::Weekly,
                100.0,
                gwt_core::timestamp::UtcTimestamp::parse_rfc3339(LATER),
            )],
            limit_reached: true,
            ..ProviderUsage::degraded(UsageProvider::Antigravity, UsageState::Ok)
        };
        let path = snapshot_store::provider_usage_snapshot_path();
        let now = gwt_core::timestamp::UtcTimestamp::now();
        snapshot_store::write_provider_usage_snapshot(&path, &[row], now).unwrap();
        assert_eq!(pick(&prefs, 1), None, "nothing is left");
    }

    /// What waits for a yes must not keep a plan with fewer models from
    /// starting: neither the level of the work nor the Project Manager's.
    #[test]
    fn a_sign_in_that_waits_for_a_yes_decides_nothing_for_the_other_tools() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["codex", "grok"], &["gpt-8-astra", "gpt-8-sol"]);
        execution_environments::mutate(|store| {
            store.was_signed_in("grok");
            Ok(())
        })
        .unwrap();
        let codex = home.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        std::fs::write(codex.join("auth.json"), by_key).unwrap();
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("codex", "codex"), ("grok", "grok")]);
        assert_eq!(pick(&prefs, 1).as_deref(), Some("grok"));
        assert_eq!(prefs.unavailable_tools_reason(1), "");
        let store = execution_environments::load().unwrap().used_by(&prefs);
        let places =
            crate::pm_registry::project_manager_places(&store, "codex", &Default::default());
        let tools: Vec<_> = places.iter().map(|place| place.tool.as_str()).collect();
        assert_eq!(tools, ["grok"]);
    }

    /// launch-resolver FR-023, AC-022: no payment on top of a plan before the
    /// user allows it, and never another model for the sake of speed.
    #[test]
    fn a_paid_speed_stays_off_until_it_is_allowed_and_never_changes_the_model() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &["claude", "codex"], &["gpt-8-astra", "gpt-8-sol"]);
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        decide(&mut prefs, 1, serde_json::json!({"level": "level_3"}));
        let fast = serde_json::json!({"speed": "fast"});
        prefs.agent_roster.as_mut().unwrap().members[0].traits =
            serde_json::from_value(fast).unwrap();
        let start = |prefs: &SchedulerPrefs, member: &str, issue: u64| {
            let candidate = prefs.member_launch_candidate(member, Some(issue)).unwrap();
            let started =
                execution_environments::candidate_as_started(prefs, candidate, Some(issue));
            (started.agent_id, started.fast_mode, started.codex_speed)
        };
        use gwt_agent::CodexSpeed::{Fast, Off};
        // The plan of Codex includes the speed.
        assert_eq!(start(&prefs, "m-claude", 1), ("codex".into(), false, Fast));
        assert_eq!(start(&prefs, "m-codex", 1), ("claude".into(), false, Off));
        assert_eq!(
            tools(&prefs.registered_launch_profiles_for_issue(1)),
            ["codex", "claude"]
        );
        prefs.execution_environments = listed(&[("claude", "claude")]);
        assert_eq!(start(&prefs, "m-claude", 1), ("claude".into(), false, Off));
        execution_environments::mutate(|store| {
            store.paid_speed_allowed = true;
            Ok(())
        })
        .unwrap();
        assert_eq!(start(&prefs, "m-claude", 1), ("claude".into(), true, Off));
        // Level 2 is Opus, which has no fast version now.
        assert_eq!(start(&prefs, "m-claude", 2), ("claude".into(), false, Off));
    }

    /// Issue #7647 AC-3: the tool comes from the project's list, not from
    /// the agent.
    #[test]
    fn registered_agents_start_with_the_environment_in_the_list_order() {
        let mut prefs = roster_prefs();
        // Never saved: each agent keeps the tool it was registered with.
        assert_eq!(prefs.current_launch_tools(), ["claude"]);
        assert_eq!(
            prefs.registered_launch_profiles_for_issue(42),
            [candidate("claude", Some("m-claude"))]
        );
        prefs
            .provider_quota_holds
            .insert("claude".into(), LATER.into());
        assert_eq!(pick(&prefs, 42), None);
        prefs.provider_quota_holds.clear();

        // Saved: every agent starts with the first environment.
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        let members = |pool: &[SchedulerLaunchProfile]| -> Vec<String> {
            pool.iter()
                .map(|profile| profile.agent_member_id.clone().unwrap())
                .collect()
        };
        let pool = prefs.registered_launch_profiles_for_issue(42);
        assert_eq!(tools(&pool), ["claude", "claude"]);
        assert_eq!(members(&pool), ["m-claude", "m-codex"]);
        assert_eq!(pool[0], candidate("claude", Some("m-claude")));
        // Tuning saved for another tool is not carried over.
        assert_eq!(
            pool[1],
            SchedulerLaunchProfile {
                agent_member_id: Some("m-codex".into()),
                ..environment_candidate("claude")
            }
        );
        assert_eq!(prefs.preview_launch_profile_pool(Some(42)), pool);
        // The saved pool keeps each agent's registered tool.
        assert_eq!(tools(&prefs.launch_profile_pool()), ["claude", "codex"]);

        // A held environment is passed for the next one.
        prefs
            .provider_quota_holds
            .insert("claude".into(), LATER.into());
        let pool = prefs.registered_launch_profiles_for_issue(42);
        assert_eq!(tools(&pool), ["codex", "codex"]);
        assert_eq!(members(&pool), ["m-claude", "m-codex"]);
        assert_eq!(pick(&prefs, 42).as_deref(), Some("codex"));

        // Every environment held: the first one is kept so the wait names it.
        prefs
            .provider_quota_holds
            .insert("codex".into(), LATER.into());
        assert_eq!(
            tools(&prefs.registered_launch_profiles_for_issue(42)),
            ["claude", "claude"]
        );
        assert_eq!(pick(&prefs, 42), None);
    }

    #[test]
    fn an_environment_no_agent_was_registered_with_is_used() {
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("grok", "grok"), ("codex", "codex")]);
        decide(&mut prefs, 42, serde_json::json!({"level": "level_1"}));
        assert_eq!(pick(&prefs, 42).as_deref(), Some("grok"));
        assert!(prefs.environment_lists_tool("grok"));
        assert!(!prefs.environment_lists_tool("claude"));
        assert!(!SchedulerPrefs::default().environment_lists_tool("codex"));
    }

    #[test]
    fn a_registered_launch_skips_what_is_gone_even_with_a_stale_project_list() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[
            ("claude:hermes", "hermes"),
            ("claude", "claude"),
            ("codex", "codex"),
        ]);
        execution_environments::mutate(|store| {
            store.register_account("claude").unwrap();
            store.register_via("claude", "hermes", None)?;
            store.register_account("codex").unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(pick(&prefs, 42).as_deref(), Some("claude"));

        // gwt no longer works with it. A project that listed nothing else goes
        // on with what the computer has, and what it saved stays.
        let mut only = prefs.clone();
        only.execution_environments = listed(&[("claude:hermes", "hermes")]);
        assert_eq!(pick(&only, 42).as_deref(), Some("claude"));
        assert_eq!(only.execution_environments[0].tool, "hermes");

        execution_environments::mutate(|store| {
            store.delete_account("claude");
            Ok(())
        })
        .unwrap();
        assert_eq!(pick(&prefs, 42).as_deref(), Some("codex"));
        assert!(!prefs.environment_allows_tool("claude"));
    }

    /// tools-and-accounts FR-055: a saved candidate of a tool gwt no longer
    /// works with starts nothing, whether or not the project has agents.
    #[test]
    fn a_saved_candidate_of_a_retired_tool_makes_way_for_the_others() {
        let home = tempfile::tempdir().unwrap();
        let _machine = machine(&home, &[], &["gpt-8-astra"]);
        let saved = |tools: &[&str]| {
            let mut prefs = SchedulerPrefs::default();
            prefs.set_launch_profile_pool(tools.iter().map(|tool| candidate(tool, None)).collect());
            prefs
        };
        let notice = gwt_agent::AgentId::Hermes.retired_notice().unwrap();
        let mut with_agents = roster_prefs();
        for member in &mut with_agents.agent_roster.as_mut().unwrap().members {
            member.agent_id = Some("hermes".into());
        }
        with_agents.set_launch_profile_pool(vec![candidate("hermes", Some("m-claude"))]);

        // Nothing else is there: the work waits and says why.
        assert_eq!(
            pick(&saved(&["hermes", "claude"]), 1).as_deref(),
            Some("claude")
        );
        assert_eq!(saved(&["hermes", "claude"]).unavailable_tools_reason(1), "");
        for prefs in [&saved(&["hermes"]), &with_agents] {
            assert_eq!(pick(prefs, 1), None);
            assert_eq!(prefs.unavailable_tools_reason(1), notice);
            assert_eq!(prefs.launch_profile_pool()[0].agent_id, "hermes");
        }

        // With another tool on the computer it goes on there.
        execution_environments::mutate(|store| {
            store.register_account("claude");
            Ok(())
        })
        .unwrap();
        for prefs in [&saved(&["hermes"]), &with_agents] {
            assert_eq!(pick(prefs, 1).as_deref(), Some("claude"));
            assert_eq!(prefs.unavailable_tools_reason(1), "");
        }

        // One that chose only such an account waits: no other plan is used.
        for tool in ["qwen", "zcode"] {
            let prefs = SchedulerPrefs {
                execution_environments: vec![ProjectExecutionEnvironment {
                    environment_id: tool.into(),
                    tool: tool.into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            assert_eq!(pick(&prefs, 1), None, "{tool}");
        }
    }

    /// runtime-environment-model FR-015: a project that uses this computer's
    /// environments follows their order and what is added later, and waits
    /// rather than use one it leaves out.
    #[test]
    fn a_project_that_follows_the_computer_uses_its_order_and_what_is_added() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let register = |tool: &str| {
            execution_environments::mutate(|store| {
                store.register_account(tool);
                Ok(())
            })
            .unwrap();
        };
        register("claude");
        register("codex");
        execution_environments::mutate(|store| {
            Ok(store.set_pm_list(&["codex".into(), "claude".into()])?)
        })
        .unwrap();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), {
            let mut prefs = roster_prefs();
            prefs.execution_environments = listed(&[("claude", "claude")]);
            prefs.execution_environments[0].docker_service = Some("app".into());
            prefs
        });
        let tools = |monitor: &SchedulerState| monitor.prefs().environment_tools().unwrap();
        assert_eq!(tools(&monitor), ["claude"]);
        // Turned off on the computer: no project falls back on the tool.
        let turn_claude = |on: bool| {
            execution_environments::mutate(|store| Ok(store.set_account_used("claude", on, &[])?))
                .unwrap()
        };
        turn_claude(false);
        assert_eq!(tools(&monitor), [""; 0]);
        assert!(!monitor.prefs().environment_allows_tool("claude"));
        assert_eq!(pick(&monitor.prefs(), 42), None, "the work waits");
        turn_claude(true);

        let ids =
            |ids: &[&str]| -> BTreeSet<String> { ids.iter().map(|id| id.to_string()).collect() };
        let use_all_but = |monitor: &mut SchedulerState, off: &[&str]| {
            monitor.set_environment_choice(ProjectEnvironmentChoice {
                off: Some(ids(off)),
                ..Default::default()
            });
        };
        use_all_but(&mut monitor, &[]);
        assert_eq!(tools(&monitor), ["codex", "claude"]);
        assert_eq!(pick(&monitor.prefs(), 42).as_deref(), Some("codex"));
        register("grok");
        assert_eq!(tools(&monitor), ["codex", "claude", "grok"]);
        let docker = monitor
            .prefs()
            .followed_environments(&execution_environments::load().unwrap())
            .unwrap()[1]
            .docker_service
            .clone();
        assert_eq!(docker.as_deref(), Some("app"), "Docker values stay");

        use_all_but(&mut monitor, &["codex"]);
        assert_eq!(tools(&monitor), ["claude", "grok"]);
        use_all_but(&mut monitor, &["codex", "claude", "grok"]);
        assert_eq!(pick(&monitor.prefs(), 42), None);
        let saved = serde_json::to_string(&monitor.prefs()).unwrap();
        let restored: SchedulerPrefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.environments_off, monitor.prefs().environments_off);

        // tools-and-accounts FR-031: only the chosen accounts, whatever is
        // added later, and never the tool's own sign-in instead of them.
        let second =
            execution_environments::mutate(|store| Ok(store.add_pool_account("codex")?.id))
                .unwrap()
                .1;
        let choose = |monitor: &mut SchedulerState, chosen: Option<&[&str]>| {
            monitor.set_environment_choice(ProjectEnvironmentChoice::of_accounts(chosen.map(ids)));
        };
        // A tool that waits for its limit goes on with another account of it.
        choose(&mut monitor, Some(&["claude", "codex"]));
        for tool in ["claude", "codex"] {
            monitor
                .provider_quota_holds
                .insert(tool.into(), LATER.into());
        }
        choose(&mut monitor, Some(&["codex"]));
        assert_eq!(monitor.provider_quota_holds.len(), 2);
        // An account that is turned off does no work.
        let turn_second = |on: bool| {
            execution_environments::mutate(|store| {
                if on {
                    store.accounts_off.remove(&second);
                } else {
                    store.accounts_off.insert(second.clone());
                }
                Ok(())
            })
            .unwrap();
        };
        turn_second(false);
        choose(&mut monitor, Some(&["codex", &second]));
        assert_eq!(monitor.provider_quota_holds.len(), 2);
        turn_second(true);
        choose(&mut monitor, Some(&["codex"]));
        choose(&mut monitor, Some(&["claude", &second]));
        assert!(monitor.provider_quota_holds.is_empty());
        register("gh");
        assert_eq!(tools(&monitor), ["codex", "claude"]);
        let prefs = monitor.prefs();
        assert!(!prefs.uses_same_accounts() && !prefs.takes_later_environments());
        assert!(!prefs.uses_sign_in("codex") && prefs.uses_sign_in(&second));
        let store = execution_environments::load().unwrap();
        assert_eq!(
            store.accounts_of_project(&prefs),
            [second.as_str(), "claude"]
        );
        assert!(store.project_leaves_out(&prefs, "grok"));
        assert!(!store.project_leaves_out(&prefs, "codex"));
        assert!(
            !store.project_leaves_out(&prefs, "qwen"),
            "it has no account here"
        );
        // Its last account of the tool is deleted: the tool goes with it.
        execution_environments::mutate(|store| {
            store.delete_account(&second);
            Ok(())
        })
        .unwrap();
        assert_eq!(tools(&monitor), ["claude"]);
        choose(&mut monitor, Some(&[&second]));
        assert_eq!(tools(&monitor), [""; 0]);
        assert_eq!(pick(&monitor.prefs(), 42), None, "the work waits");
        choose(&mut monitor, None);
        assert!(monitor.prefs().uses_same_accounts());
        assert_eq!(tools(&monitor), ["codex", "claude", "grok"]);
    }

    /// Scheduler FR-044, AC-034: a tool that starts nothing, because it is
    /// turned off or the project leaves it out, is not one that is still free.
    /// The refused one is tried again all the same.
    #[test]
    fn an_unused_tool_does_not_stop_the_next_try_after_a_limit_without_a_reset() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        execution_environments::mutate(|store| {
            store.register_account("claude");
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        let turn_claude = |on: bool| {
            execution_environments::mutate(|store| Ok(store.set_account_used("claude", on, &[])?))
                .unwrap()
        };
        let refused = |off: Option<&str>| {
            let mut monitor =
                SchedulerState::with_prefs(SchedulerConfig::default(), roster_prefs());
            monitor.set_enabled(true);
            if let Some(tool) = off {
                monitor.set_environment_choice(ProjectEnvironmentChoice {
                    off: Some(BTreeSet::from([tool.to_string()])),
                    ..Default::default()
                });
            }
            monitor.record_provider_quota_failure(
                "codex",
                42,
                PROVIDER_QUOTA_UNKNOWN_RESET_AT,
                None,
                "2026-12-27T00:00:00Z",
            );
            monitor
        };
        let tried_again = |mut monitor: SchedulerState| {
            monitor.retry_unknown_quota_hold("2026-12-27T00:29:00Z");
            assert!(monitor.provider_quota_holds.contains_key("codex"));
            monitor.retry_unknown_quota_hold("2026-12-27T00:31:00Z");
            !monitor.provider_quota_holds.contains_key("codex")
        };
        assert!(!tried_again(refused(None)), "claude is free");
        assert!(tried_again(refused(Some("claude"))), "left out here");
        turn_claude(false);
        assert!(tried_again(refused(None)), "turned off on this computer");
        let waits = refused(None).agent_status_at("2026-12-27T00:01:00Z");
        assert!(
            waits.needs_human_fleet.is_some(),
            "and until then the wait is shown"
        );
        turn_claude(true);
        assert!(!tried_again(refused(None)));
    }

    /// tools-and-accounts FR-007 (AC-041): one contract is one allowance, also
    /// where two tools use it. The second does not start only to be refused.
    #[test]
    fn a_limit_stops_every_tool_that_has_no_other_account() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex = home.path().join(".codex");
        let _codex = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", &codex);
        execution_environments::mutate(|store| {
            store.was_signed_in("claude");
            store
                .environments
                .push(execution_environments::ExecutionEnvironment {
                    id: "claude:grok".into(),
                    name: "Grok Build on Claude".into(),
                    account_id: "claude".into(),
                    via_tool: "grok".into(),
                    runtime: Default::default(),
                });
            store.register_account("codex").unwrap();
            Ok(())
        })
        .unwrap();
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("claude:grok", "grok")]);
        assert_eq!(pick(&prefs, 42).as_deref(), Some("grok"));
        prefs
            .provider_quota_holds
            .insert("codex".into(), LATER.into());
        assert_eq!(
            pick(&prefs, 42).as_deref(),
            Some("grok"),
            "another contract"
        );
        prefs
            .provider_quota_holds
            .insert("claude".into(), LATER.into());
        assert_eq!(pick(&prefs, 42), None, "the same contract");
        assert!(prefs
            .unavailable_tools_reason(42)
            .contains("Grok Build is at its usage limit until"));
        assert_eq!(
            prefs
                .launch_admission_provider_quota_holds()
                .get("grok")
                .map(String::as_str),
            Some(LATER)
        );

        // It has a second account, as an older gwt could save it, that nobody
        // was refused on.
        execution_environments::mutate(|store| {
            let mut second = store.environment("claude:grok").unwrap().clone();
            second.id = "codex:grok".into();
            second.account_id = "codex".into();
            store.environments.push(second);
            Ok(())
        })
        .unwrap();
        prefs.provider_quota_holds.remove("codex");
        assert_eq!(pick(&prefs, 42).as_deref(), Some("grok"));

        // Signed in with a key, it is billed for each use and waits for a yes:
        // that is no account to go on with (FR-008).
        std::fs::create_dir_all(&codex).unwrap();
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        std::fs::write(codex.join("auth.json"), by_key).unwrap();
        assert_eq!(
            prefs
                .launch_admission_provider_quota_holds()
                .get("grok")
                .map(String::as_str),
            Some(LATER)
        );
        assert_eq!(pick(&prefs, 42), None);
        std::fs::remove_file(codex.join("auth.json")).unwrap();

        // The wait ends with the first of its accounts that is back.
        let sooner = "2998-01-01T00:00:00Z";
        prefs
            .provider_quota_holds
            .insert("codex".into(), sooner.into());
        assert_eq!(
            prefs
                .launch_admission_provider_quota_holds()
                .get("grok")
                .map(String::as_str),
            Some(sooner)
        );
        prefs.provider_quota_holds.clear();
        assert_eq!(pick(&prefs, 42).as_deref(), Some("grok"));
    }

    /// Scheduler FR-044: a tool that waits with another one does not keep the
    /// refused one from being tried again.
    #[test]
    fn two_tools_on_one_contract_are_tried_again_together() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        execution_environments::mutate(|store| {
            store.register_account("claude").unwrap();
            store
                .environments
                .push(execution_environments::ExecutionEnvironment {
                    id: "claude:grok".into(),
                    name: "Grok Build on Claude".into(),
                    account_id: "claude".into(),
                    via_tool: "grok".into(),
                    runtime: Default::default(),
                });
            Ok(())
        })
        .unwrap();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), roster_prefs());
        monitor.set_enabled(true);
        monitor.record_provider_quota_failure(
            "claude",
            42,
            PROVIDER_QUOTA_UNKNOWN_RESET_AT,
            None,
            "2026-12-27T00:00:00Z",
        );
        let held = |monitor: &SchedulerState| {
            monitor
                .admission_provider_quota_holds()
                .into_keys()
                .collect::<Vec<_>>()
        };
        assert_eq!(held(&monitor), ["claude", "grok"]);
        monitor.retry_unknown_quota_hold("2026-12-27T00:31:00Z");
        assert_eq!(held(&monitor), [""; 0]);
    }

    #[test]
    fn an_issue_planned_for_an_agent_starts_it_with_the_environment() {
        let mut prefs = roster_prefs();
        prefs.pending_launch_deliveries.push(
            serde_json::from_value(serde_json::json!({
                "agent_member_id": "m-codex", "delivery_id": "delivery-41", "issue_number": 41,
                "branch_name": "work/issue-41",
                "linked_issue_kind": crate::LinkedIssueKind::Issue,
                "claim_id": "claim-41", "created_at": NOW,
            }))
            .unwrap(),
        );
        assert_eq!(pick(&prefs, 41).as_deref(), Some("codex"));

        prefs.execution_environments = listed(&[("claude", "claude")]);
        let mut pool = prefs.launch_profile_pool();
        pool.retain(|profile| profile.agent_member_id.as_deref() != Some("m-codex"));
        prefs.set_launch_profile_pool(pool);
        let pool = prefs.registered_launch_profiles_for_issue(41);
        assert_eq!(tools(&pool), ["claude"]);
        assert_eq!(pool[0].agent_member_id.as_deref(), Some("m-codex"));
        assert_eq!(
            prefs.member_launch_candidate("m-codex", Some(41)),
            pool.first().cloned()
        );
    }

    #[test]
    fn registered_agents_start_with_the_tools_of_the_environment() {
        let mut prefs = roster_prefs();
        let started_tools = |prefs: &SchedulerPrefs| -> Vec<(String, Option<String>)> {
            prefs
                .effective_launch_profiles()
                .iter()
                .map(|profile| (profile.agent_id.clone(), profile.agent_member_id.clone()))
                .collect()
        };
        assert_eq!(
            started_tools(&prefs),
            [
                ("claude".to_string(), Some("m-claude".to_string())),
                ("codex".to_string(), Some("m-codex".to_string())),
            ]
        );
        prefs.execution_environments = listed(&[("codex", "codex")]);
        assert_eq!(
            started_tools(&prefs),
            [
                ("codex".to_string(), Some("m-claude".to_string())),
                ("codex".to_string(), Some("m-codex".to_string())),
            ]
        );
    }

    #[test]
    fn the_saved_list_is_unique_per_tool_and_survives_a_round_trip() {
        let mut monitor =
            SchedulerState::with_prefs(SchedulerConfig::default(), SchedulerPrefs::default());
        assert!(monitor.set_execution_environments(listed(&[
            ("claude", "Claude Code"),
            ("grok", "grok"),
            ("other", "claude"),
            ("", "codex"),
        ])));
        let prefs = monitor.prefs();
        assert_eq!(
            prefs.execution_environments,
            listed(&[("claude", "claude"), ("grok", "grok"), ("other", "claude"),])
        );
        assert_eq!(
            prefs.environment_tools_in(None).unwrap(),
            ["claude", "grok"],
            "a tool is tried once"
        );
        assert!(!monitor.set_execution_environments(prefs.execution_environments.clone()));

        let saved = serde_json::to_string(&prefs).unwrap();
        let restored: SchedulerPrefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            restored.execution_environments,
            prefs.execution_environments
        );
        // Settings saved before the list existed read as "never saved".
        let legacy = serde_json::to_string(&SchedulerPrefs::default()).unwrap();
        assert!(!legacy.contains("execution_environments"));
        let legacy: SchedulerPrefs = serde_json::from_str(&legacy).unwrap();
        assert!(legacy.execution_environments.is_empty());
    }
}
