use super::*;
use crate::execution_environments::{self, Store};
use crate::launch_wizard::model_ranks::{model_for, RankedModel};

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
            let tool = normalize_issue_monitor_provider(&entry.tool)?;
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

fn environment_candidate(tool: &str) -> IssueMonitorLaunchProfile {
    IssueMonitorLaunchProfile::for_tool(tool)
}

impl IssueMonitorLaunchProfile {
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

/// What a project uses of this computer's execution environments and sign-ins
/// (runtime-environment-model FR-015 and FR-020).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEnvironmentChoice {
    /// See [`IssueMonitorPrefs::environments_off`].
    pub off: Option<BTreeSet<String>>,
    /// See [`IssueMonitorPrefs::sign_ins_off`].
    pub sign_ins_off: BTreeSet<String>,
    /// See [`IssueMonitorPrefs::environments_known`].
    pub known: Option<BTreeSet<String>>,
}

impl ProjectEnvironmentChoice {
    /// Use the environments of this computer without `off`. An environment
    /// the project uses from now on is one it knows.
    pub fn leave_out_environments(&mut self, store: &Store, off: BTreeSet<String>) {
        if let Some(known) = &mut self.known {
            known.extend(
                store
                    .environments
                    .iter()
                    .map(|environment| &environment.id)
                    .filter(|id| !off.contains(*id))
                    .cloned(),
            );
        }
        self.off = Some(off);
    }

    /// Take what is added to this computer later, or not. What the project
    /// uses now stays the same.
    pub fn take_later(&mut self, store: &Store, later: bool) {
        let environments = || store.environments.iter().map(|item| item.id.clone());
        let accounts = || store.accounts.iter().map(|item| item.id.clone());
        match (&self.known, later) {
            (Some(known), true) => {
                let unknown = |id: &String| !known.contains(id);
                self.off
                    .get_or_insert_with(BTreeSet::new)
                    .extend(environments().filter(unknown));
                self.sign_ins_off.extend(accounts().filter(unknown));
                self.known = None;
            }
            (None, false) => {
                self.off.get_or_insert_with(BTreeSet::new);
                self.known = Some(environments().chain(accounts()).collect());
            }
            _ => {}
        }
    }
}

impl IssueMonitorPrefs {
    /// The saved list's tools in priority order, or `None` when the list was
    /// never saved and launches choose as they always did.
    pub(super) fn environment_tools(&self) -> Option<Vec<String>> {
        if self.execution_environments.is_empty() && self.environments_off.is_none() {
            return None;
        }
        let store = execution_environments::load().ok();
        self.environment_tools_in(store.as_ref())
    }

    fn environment_tools_in(&self, store: Option<&Store>) -> Option<Vec<String>> {
        let followed = store.and_then(|store| self.followed_environments(store));
        // A project that uses none of this computer's environments waits; it
        // never goes back to one it leaves out.
        let follows = self.environments_off.is_some();
        let list = match followed {
            Some(list) => list
                .into_iter()
                .filter(|entry| {
                    gwt_agent::resolve_agent_id(&entry.tool)
                        .is_some_and(|tool| tool.supports_monitor_initial_prompt())
                })
                .collect(),
            None if follows => Vec::new(),
            None => normalize_project_execution_environments(self.execution_environments.clone()),
        };
        let mut seen = BTreeSet::new();
        (follows || !list.is_empty()).then(|| {
            list.into_iter()
                .filter(|entry| {
                    store.is_none_or(|store| !store.environment_was_deleted(&entry.environment_id))
                })
                .map(|entry| entry.tool)
                .filter(|tool| seen.insert(tool.clone()))
                .collect()
        })
    }

    fn knows(&self, id: &str) -> bool {
        self.environments_known
            .as_ref()
            .is_none_or(|known| known.contains(id))
    }

    fn uses_environment(&self, id: &str) -> bool {
        self.knows(id)
            && self
                .environments_off
                .as_ref()
                .is_none_or(|off| !off.contains(id))
    }

    /// Whether the project uses a sign-in of this computer.
    pub fn uses_sign_in(&self, account_id: &str) -> bool {
        self.knows(account_id) && !self.sign_ins_off.contains(account_id)
    }

    /// The sign-ins of this computer that the project does not use, also ones
    /// added since it chose.
    pub fn sign_ins_left_out(&self, store: &Store) -> BTreeSet<String> {
        store
            .accounts
            .iter()
            .filter(|account| !self.uses_sign_in(&account.id))
            .map(|account| account.id.clone())
            .collect()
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
            .filter(|environment| self.uses_environment(&environment.id))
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
            _ => self
                .effective_launch_tiers()
                .into_iter()
                .flatten()
                .collect(),
        };
        let mut seen = BTreeSet::new();
        candidates
            .iter()
            .filter_map(|profile| normalize_issue_monitor_provider(&profile.agent_id))
            .filter(|tool| seen.insert(tool.clone()))
            .collect()
    }

    /// Candidates of a pool that names no registered agent, limited to the
    /// project's environments and put in their priority order. An environment
    /// the pool has no candidate for starts with the tool's defaults.
    pub(super) fn environment_candidates(
        &self,
        pool: Vec<IssueMonitorLaunchProfile>,
    ) -> Vec<IssueMonitorLaunchProfile> {
        let Some(tools) = self.environment_tools() else {
            return pool;
        };
        tools
            .iter()
            .map(|tool| {
                pool.iter()
                    .find(|profile| {
                        normalize_issue_monitor_provider(&profile.agent_id).as_ref() == Some(tool)
                    })
                    .cloned()
                    .unwrap_or_else(|| environment_candidate(tool))
            })
            .collect()
    }

    /// The saved pool as launches use it now: registered agents on the
    /// environment they start with, any other pool limited to the project's
    /// environments.
    pub fn preview_launch_profile_pool(&self) -> Vec<IssueMonitorLaunchProfile> {
        let pool = self.launch_profile_pool();
        if pool
            .first()
            .is_some_and(|profile| profile.agent_member_id.is_some())
        {
            return self.agent_candidates_on_environment(pool, |_| true);
        }
        self.environment_candidates(pool)
    }

    /// Issue #7647 (SPEC #7007 items 82 and 243): a registered agent is not
    /// tied to a tool. Its sessions start with the first of the project's
    /// environments that is not held by a refused launch; when every one is
    /// held, the first is kept so the wait names it. `None` when the project
    /// never saved a list, where an agent keeps the tool it was registered
    /// with.
    fn first_environment_tool(
        &self,
        tools: Vec<String>,
        mut usable: impl FnMut(&str) -> bool,
    ) -> Option<String> {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut held = None;
        for tool in tools {
            if hold_reset_after(&self.provider_quota_holds, &tool, now).is_some() {
                held.get_or_insert(tool);
            } else if usable(&tool) {
                return Some(tool);
            }
        }
        held.filter(|tool| usable(tool))
    }

    fn member_environment_order(&self, store: &Store, member_id: &str) -> Option<Vec<String>> {
        let priority = store.agent_priority_ids(member_id)?;
        let (_, allowed) = execution_environments::project_list(store, self);
        let allowed_tool = |id: &str| {
            let entry = allowed.iter().find(|entry| entry.environment_id == id)?;
            let environment = store.environment(id)?;
            (entry.tool == environment.via_tool).then(|| entry.tool.clone())
        };
        Some(priority.iter().filter_map(|id| allowed_tool(id)).collect())
    }

    pub(crate) fn environment_switch(
        &self,
        store: &Store,
        member_id: &str,
        selected: &str,
    ) -> Option<(String, String)> {
        let order = self
            .member_environment_order(store, member_id)
            .or_else(|| self.environment_tools_in(Some(store)))?;
        let (preferred, alternatives) = order.split_first()?;
        alternatives
            .iter()
            .any(|tool| tool == selected)
            .then(|| (preferred.clone(), selected.to_string()))
    }

    pub(super) fn member_environment_tool(
        &self,
        store: &Store,
        member_id: &str,
        mut usable: impl FnMut(&str) -> bool,
    ) -> Option<String> {
        // Issue #9052: an environment that cannot start this agent at its
        // proficiency is passed over like any other it cannot use.
        let mut usable = |tool: &str| {
            execution_environments::member_model_unavailable(store, self, member_id, tool).is_none()
                && usable(tool)
        };
        let Some(tools) = self.member_environment_order(store, member_id) else {
            return self.first_environment_tool(self.environment_tools_in(Some(store))?, usable);
        };
        let now = gwt_core::timestamp::UtcTimestamp::now();
        tools.into_iter().find(|tool| {
            hold_reset_after(&self.provider_quota_holds, tool, now).is_none() && usable(tool)
        })
    }

    /// Why a tool cannot start some implementation agent at its proficiency
    /// (Issue #9052); empty when every one can.
    pub fn unavailable_models_reason(&self) -> String {
        let Ok(store) = execution_environments::load() else {
            return String::new();
        };
        let mut reasons = BTreeSet::new();
        for member in self.agent_roster.iter().flat_map(|roster| &roster.members) {
            if member.implementation_eligible() {
                reasons.extend(self.member_unavailable_models(&store, member));
            }
        }
        reasons.into_iter().collect::<Vec<_>>().join("; ")
    }

    /// The same for one agent, over the environments it could start on.
    pub(super) fn member_unavailable_models(
        &self,
        store: &Store,
        member: &crate::agent_names::AgentMember,
    ) -> Vec<String> {
        let id = &member.agent_member_id;
        self.member_environment_order(store, id)
            .or_else(|| self.environment_tools_in(Some(store)))
            .unwrap_or_else(|| member.agent_id.iter().cloned().collect())
            .iter()
            .filter_map(|tool| {
                execution_environments::member_model_unavailable(store, self, id, tool)
            })
            .collect()
    }

    pub(crate) fn member_environment_allows_tool(&self, member_id: &str, tool: &str) -> bool {
        execution_environments::load().is_ok_and(|store| {
            self.member_environment_order(&store, member_id)
                .or_else(|| {
                    self.environments_off.as_ref()?;
                    self.environment_tools_in(Some(&store))
                })
                .map_or_else(
                    || {
                        let id = self
                            .execution_environments
                            .iter()
                            .find(|entry| entry.tool == tool)
                            .map_or(tool, |entry| &entry.environment_id);
                        !store.environment_was_deleted(id)
                    },
                    |tools| tools.iter().any(|candidate| candidate == tool),
                )
        })
    }

    pub(crate) fn member_environment_overrides_tool(&self, member_id: &str, tool: &str) -> bool {
        execution_environments::load().ok().is_some_and(|store| {
            self.member_environment_order(&store, member_id)
                .is_some_and(|tools| tools.iter().any(|candidate| candidate == tool))
        })
    }

    /// Registered agents' saved candidates as they start now. The saved pool
    /// itself keeps each agent's registered tool.
    pub(super) fn agent_candidates_on_environment(
        &self,
        candidates: Vec<IssueMonitorLaunchProfile>,
        usable: impl Fn(&str) -> bool,
    ) -> Vec<IssueMonitorLaunchProfile> {
        let Ok(store) = execution_environments::load() else {
            return Vec::new();
        };
        candidates
            .into_iter()
            .filter_map(|candidate| {
                let id = candidate.agent_member_id.as_deref().unwrap_or_default();
                if let Some(tool) = self.member_environment_tool(&store, id, &usable) {
                    return Some(candidate.on_tool(&tool));
                }
                (self.environment_tools_in(Some(&store)).is_none()
                    && store.agent_priority_ids(id).is_none()
                    && !store.environment_was_deleted(&candidate.agent_id)
                    && execution_environments::member_model_unavailable(
                        &store,
                        self,
                        id,
                        &candidate.agent_id,
                    )
                    .is_none())
                .then_some(candidate)
            })
            .collect()
    }

    /// Issue #7771: resolve a registered member's launch as it would start.
    /// A saved project environment supplies the tool for every member.
    /// Projects without a list use the member's saved launch profile or a
    /// general launch profile for the member's registered tool.
    pub fn member_launch_candidate(&self, member_id: &str) -> Option<IssueMonitorLaunchProfile> {
        self.member_launch_candidate_with_tool_filter(member_id, |_| true)
    }

    pub fn member_launch_candidate_with_tool_filter(
        &self,
        member_id: &str,
        usable: impl Fn(&str) -> bool,
    ) -> Option<IssueMonitorLaunchProfile> {
        let store = execution_environments::load().ok()?;
        let pool = self.launch_profile_pool();
        let member = self
            .agent_roster
            .as_ref()?
            .members
            .iter()
            .find(|member| member.agent_member_id == member_id)?;
        self.member_candidate_with_store(&store, &pool, member, usable)
    }

    pub(super) fn member_candidate_with_store(
        &self,
        store: &Store,
        pool: &[IssueMonitorLaunchProfile],
        member: &crate::agent_names::AgentMember,
        usable: impl FnMut(&str) -> bool,
    ) -> Option<IssueMonitorLaunchProfile> {
        let member_id = &member.agent_member_id;
        if let Some(tool) = self.member_environment_tool(store, member_id, usable) {
            return Some(self.member_candidate_on_environment(pool, member_id, &tool));
        }
        if store.agent_priority_ids(member_id).is_some()
            || self.environment_tools_in(Some(store)).is_some()
        {
            return None;
        }
        self.legacy_member_candidate(pool, member)
            .filter(|candidate| !store.environment_was_deleted(&candidate.agent_id))
    }

    pub(super) fn legacy_member_profile<'pool>(
        pool: &'pool [IssueMonitorLaunchProfile],
        member: &crate::agent_names::AgentMember,
    ) -> Option<&'pool IssueMonitorLaunchProfile> {
        pool.iter()
            .find(|profile| profile.agent_member_id.as_deref() == Some(&member.agent_member_id))
            .or_else(|| {
                let tool = normalize_issue_monitor_provider(member.agent_id.as_deref()?)?;
                pool.iter().find(|profile| {
                    normalize_issue_monitor_provider(&profile.agent_id).as_ref() == Some(&tool)
                })
            })
    }

    pub(super) fn legacy_member_candidate(
        &self,
        pool: &[IssueMonitorLaunchProfile],
        member: &crate::agent_names::AgentMember,
    ) -> Option<IssueMonitorLaunchProfile> {
        let profile = Self::legacy_member_profile(pool, member)?;
        let tool = member
            .agent_id
            .as_deref()
            .and_then(normalize_issue_monitor_provider);
        if normalize_issue_monitor_provider(&profile.agent_id) != tool {
            return None;
        }
        // Issue #9052: this agent has no other environment to pass on to. The
        // definitions are read only for a level its tool does not list.
        if member.traits.proficiency.is_some_and(|level| {
            matches!(
                model_for(&profile.agent_id, level, false),
                RankedModel::Unavailable { .. }
            )
        }) && execution_environments::load().map_or(true, |store| {
            execution_environments::member_model_unavailable(
                &store,
                self,
                &member.agent_member_id,
                &profile.agent_id,
            )
            .is_some()
        }) {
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
        pool: &[IssueMonitorLaunchProfile],
        member_id: &str,
        tool: &str,
    ) -> IssueMonitorLaunchProfile {
        let mut candidate = pool
            .iter()
            .find(|profile| profile.agent_member_id.as_deref() == Some(member_id))
            .cloned()
            .map_or_else(
                || self.default_member_candidate(member_id, tool),
                |profile| profile.on_tool(tool),
            );
        candidate.agent_member_id = Some(member_id.to_string());
        candidate
    }

    fn default_member_candidate(&self, member_id: &str, tool: &str) -> IssueMonitorLaunchProfile {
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
        let names = |profile: &IssueMonitorLaunchProfile, id: &str| {
            profile.agent_member_id.as_deref() == Some(id)
        };
        let Some(index) = pool.iter().position(|profile| names(profile, member_id)) else {
            return true;
        };
        let released = pool.remove(index);
        let tool = normalize_issue_monitor_provider(&released.agent_id);
        let others: Vec<(String, String)> = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter(|member| {
                member.agent_member_id != member_id && member.implementation_eligible()
            })
            .filter_map(|member| {
                let tool = normalize_issue_monitor_provider(member.agent_id.as_deref()?)?;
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

    /// Whether `tool` is one of the project's saved environments, which any
    /// registered agent may start a session with.
    pub fn environment_lists_tool(&self, tool: &str) -> bool {
        normalize_issue_monitor_provider(tool).is_some_and(|tool| {
            self.environment_tools()
                .is_some_and(|tools| tools.contains(&tool))
        })
    }

    /// Order one tier's candidates by the project's environments and drop the
    /// ones the project does not use.
    pub(super) fn environment_tier(
        &self,
        tier: Vec<IssueMonitorLaunchProfile>,
    ) -> Vec<IssueMonitorLaunchProfile> {
        let Some(tools) = self.environment_tools() else {
            return tier;
        };
        let position = |profile: &IssueMonitorLaunchProfile| {
            let tool = normalize_issue_monitor_provider(&profile.agent_id)?;
            tools.iter().position(|listed| *listed == tool)
        };
        let mut tier: Vec<_> = tier
            .into_iter()
            .filter_map(|profile| Some((position(&profile)?, profile)))
            .collect();
        tier.sort_by_key(|(position, _)| *position);
        tier.into_iter().map(|(_, profile)| profile).collect()
    }
}

impl IssueMonitorLaunchProfile {
    /// This candidate started with `tool`. Tuning saved for another tool does
    /// not carry over: the agent's traits and the environment's runtime
    /// options fill it in when the session starts.
    pub fn on_tool(mut self, tool: &str) -> Self {
        if normalize_issue_monitor_provider(&self.agent_id).as_deref() != Some(tool) {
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

impl IssueMonitorState {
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

    /// Replace what the project uses of this computer. Its Docker values stay.
    pub fn set_environment_choice(&mut self, choice: ProjectEnvironmentChoice) {
        self.environments_off = choice.off;
        self.sign_ins_off = choice.sign_ins_off;
        self.environments_known = choice.known;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-11-20T00:00:00Z";
    const LATER: &str = "2999-01-01T00:00:00Z";

    fn candidate(agent_id: &str, member: Option<&str>) -> IssueMonitorLaunchProfile {
        IssueMonitorLaunchProfile {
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

    fn tools(profiles: &[IssueMonitorLaunchProfile]) -> Vec<&str> {
        profiles
            .iter()
            .map(|profile| profile.agent_id.as_str())
            .collect()
    }

    fn pick(prefs: &IssueMonitorPrefs, issue_number: u64) -> Option<String> {
        let pool = prefs.registered_launch_profiles_for_issue(issue_number);
        let selection = select_launch_profile(
            &pool,
            &prefs.launch_admission_provider_quota_holds(),
            None,
            NOW,
        );
        selection.selected.map(|index| pool[index].agent_id.clone())
    }

    fn roster_prefs() -> IssueMonitorPrefs {
        let member = |id: &str, tool: &str| {
            serde_json::json!({
                "agent_member_id": id, "agent_id": tool, "name": id,
                "enabled": true, "created_at": NOW,
            })
        };
        let mut prefs = IssueMonitorPrefs {
            agent_roster: Some(
                serde_json::from_value(serde_json::json!({
                    "schema_version": 1, "revision": 1,
                    "members": [member("m-claude", "claude"), member("m-codex", "codex")],
                }))
                .unwrap(),
            ),
            ..IssueMonitorPrefs::default()
        };
        prefs.set_launch_profile_pool(vec![
            candidate("claude", Some("m-claude")),
            candidate("codex", Some("m-codex")),
        ]);
        prefs
    }

    #[test]
    fn a_project_that_never_saved_a_list_chooses_as_before() {
        let mut prefs = IssueMonitorPrefs::default();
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
        let prefer = |mut profile: IssueMonitorLaunchProfile| {
            profile.prefer_for = vec!["kind:spec".into()];
            profile
        };
        let mut prefs = IssueMonitorPrefs::default();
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
                .member_launch_candidate("m-codex")
                .and_then(|profile| profile.agent_member_id)
                .as_deref(),
            Some("m-codex")
        );
    }

    /// Issue #4777 AC-CAND6: a member leaving the project hands its candidate
    /// over, so the tool the project starts stays the same while it can.
    #[test]
    fn a_released_candidate_goes_to_a_member_of_the_same_tool() {
        let ids = |prefs: &IssueMonitorPrefs| -> Vec<(String, String)> {
            prefs
                .launch_profile_pool()
                .into_iter()
                .map(|profile| (profile.agent_member_id.unwrap(), profile.agent_id))
                .collect()
        };
        let pair = |id: &str, tool: &str| (id.to_string(), tool.to_string());
        let add = |prefs: &mut IssueMonitorPrefs, id: &str, tool: &str| {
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
        let mut prefs = IssueMonitorPrefs::default();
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
        let mut prefs = IssueMonitorPrefs::default();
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

    /// Issue #9052 (model-capability-mapping AC-005, AC-006): an environment
    /// that does not list the model of an agent's proficiency is passed over,
    /// and a lower one starts only where the agent's list allows it.
    #[test]
    fn an_environment_without_the_model_of_the_proficiency_is_passed_over() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let catalog = home.path().join("models_cache.json");
        std::fs::write(
            &catalog,
            r#"{"models":[{"slug":"gpt-8-sol","visibility":"list"}]}"#,
        )
        .unwrap();
        let _catalog = crate::launch_wizard::codex_models::test_override::set(catalog);
        execution_environments::mutate(|store| {
            store.register_account("claude");
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        let mut prefs = roster_prefs();
        for member in &mut prefs.agent_roster.as_mut().unwrap().members {
            member.traits.proficiency = Some(crate::agent_names::Proficiency::Level3);
        }
        let started = |prefs: &IssueMonitorPrefs, member: &str| {
            let candidate = prefs.member_launch_candidate(member)?;
            let started = execution_environments::candidate_as_started(prefs, candidate, false);
            Some((started.agent_id, started.model.unwrap()))
        };
        let of = |tool: &str, model: &str| Some((tool.to_string(), model.to_string()));

        // Never saved a list: the agent has only the tool it is registered with.
        assert_eq!(started(&prefs, "m-claude"), of("claude", "fable"));
        assert_eq!(started(&prefs, "m-codex"), None);
        assert!(prefs
            .unavailable_models_reason()
            .contains("Codex lists no astra model"));

        prefs.execution_environments = listed(&[("codex", "codex"), ("claude", "claude")]);
        assert_eq!(started(&prefs, "m-codex"), of("claude", "fable"));
        prefs.execution_environments = listed(&[("codex", "codex")]);
        assert!(prefs.registered_launch_profiles_for_issue(42).is_empty());

        let ids = ["codex".to_string()];
        execution_environments::mutate(|store| {
            store
                .set_agent_list_with_downgrades("m-codex", &ids, &ids)
                .map_err(|refusal| std::io::Error::other(refusal.to_string()))
        })
        .unwrap();
        assert_eq!(started(&prefs, "m-codex"), of("codex", "gpt-8-sol"));
        assert_eq!(
            started(&prefs, "m-claude"),
            None,
            "only where it is allowed"
        );
        // A model the user saved on the environment is used at any level.
        execution_environments::mutate(|store| {
            store
                .environments
                .iter_mut()
                .find(|environment| environment.id == "codex")
                .unwrap()
                .runtime
                .model = Some("gpt-8-sol".into());
            Ok(())
        })
        .unwrap();
        assert_eq!(started(&prefs, "m-claude"), of("codex", "gpt-8-sol"));
        assert_eq!(prefs.unavailable_models_reason(), "");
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
        let members = |pool: &[IssueMonitorLaunchProfile]| -> Vec<String> {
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
            IssueMonitorLaunchProfile {
                agent_member_id: Some("m-codex".into()),
                ..environment_candidate("claude")
            }
        );
        assert_eq!(prefs.preview_launch_profile_pool(), pool);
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
        assert_eq!(pick(&prefs, 42).as_deref(), Some("grok"));
        assert!(prefs.environment_lists_tool("grok"));
        assert!(!prefs.environment_lists_tool("claude"));
        assert!(!IssueMonitorPrefs::default().environment_lists_tool("codex"));
    }

    #[test]
    fn a_members_priority_intersects_each_projects_allowed_environment_ids() {
        let mut prefs = roster_prefs();
        let mut store = crate::execution_environments::Store::default();
        for tool in ["claude", "codex", "grok"] {
            store.register_account(tool).unwrap();
        }
        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        store
            .set_agent_list(
                "m-claude",
                &["grok".into(), "codex".into(), "claude".into()],
            )
            .unwrap();
        let choice = |prefs: &IssueMonitorPrefs, member: &str| {
            prefs.member_environment_tool(&store, member, |_| true)
        };
        assert_eq!(choice(&prefs, "m-codex").as_deref(), Some("claude"));
        // #8552 D-4: the project order is the member's default order.
        assert_eq!(
            prefs
                .member_environment_tool(&store, "m-codex", |tool| tool != "claude")
                .as_deref(),
            Some("codex")
        );
        assert_eq!(
            prefs.member_environment_tool(&store, "m-codex", |_| false),
            None
        );
        assert_eq!(choice(&prefs, "m-claude").as_deref(), Some("codex"));
        assert_eq!(
            prefs
                .member_environment_tool(&store, "m-claude", |tool| tool != "codex")
                .as_deref(),
            Some("claude")
        );
        assert_eq!(
            prefs.environment_switch(&store, "m-claude", "claude"),
            Some(("codex".into(), "claude".into()))
        );
        assert_eq!(prefs.environment_switch(&store, "m-claude", "codex"), None);
        assert_eq!(prefs.environment_switch(&store, "m-claude", "grok"), None);
        let mut other = prefs.clone();
        other
            .execution_environments
            .insert(0, listed(&[("grok", "grok")]).remove(0));
        assert_eq!(choice(&other, "m-claude").as_deref(), Some("grok"));
        prefs
            .execution_environments
            .retain(|entry| entry.tool != "codex");
        assert_eq!(choice(&prefs, "m-claude").as_deref(), Some("claude"));
        assert_eq!(choice(&other, "m-claude").as_deref(), Some("grok"));
        assert_eq!(
            store.agent_priorities["m-claude"].environment_ids,
            ["grok", "codex", "claude"]
        );
    }

    #[test]
    fn a_registered_launch_skips_a_removed_environment_even_with_a_stale_project_list() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut prefs = roster_prefs();
        prefs.execution_environments = listed(&[("codex", "codex"), ("claude:hermes", "hermes")]);
        execution_environments::mutate(|store| {
            store.register_account("codex").unwrap();
            store.register_account("claude").unwrap();
            store.register_via("claude", "hermes", None)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(pick(&prefs, 42).as_deref(), Some("codex"));

        execution_environments::mutate(|store| {
            store.set_agent_list("m-claude", &["claude:hermes".into()])?;
            Ok(())
        })
        .unwrap();
        assert_eq!(pick(&prefs, 42).as_deref(), Some("hermes"));

        execution_environments::mutate(|store| Ok(store.delete_environment("claude:hermes")?))
            .unwrap();
        assert_eq!(pick(&prefs, 42).as_deref(), Some("codex"));
        assert!(!prefs.member_environment_allows_tool("m-claude", "hermes"));
        assert!(
            execution_environments::load().unwrap().agent_priorities["m-claude"]
                .reverted_to_project
        );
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
        let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), {
            let mut prefs = roster_prefs();
            prefs.execution_environments = listed(&[("claude", "claude")]);
            prefs.execution_environments[0].docker_service = Some("app".into());
            prefs
        });
        let tools = |monitor: &IssueMonitorState| monitor.prefs().environment_tools().unwrap();
        assert_eq!(tools(&monitor), ["claude"]);

        let use_all_but = |monitor: &mut IssueMonitorState, off: BTreeSet<String>| {
            let mut choice = monitor.prefs().environment_choice();
            choice.leave_out_environments(&execution_environments::load().unwrap(), off);
            monitor.set_environment_choice(choice);
        };
        use_all_but(&mut monitor, BTreeSet::new());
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

        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect();
        use_all_but(&mut monitor, ids(&["codex"]));
        assert_eq!(tools(&monitor), ["claude", "grok"]);
        use_all_but(&mut monitor, ids(&["codex", "claude", "grok"]));
        assert_eq!(pick(&monitor.prefs(), 42), None);
        let saved = serde_json::to_string(&monitor.prefs()).unwrap();
        let restored: IssueMonitorPrefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.environments_off, monitor.prefs().environments_off);

        // FR-015: a project that takes nothing new keeps what it uses now.
        use_all_but(&mut monitor, ids(&["codex"]));
        let turn = |monitor: &mut IssueMonitorState, later: bool| {
            let mut choice = monitor.prefs().environment_choice();
            choice.take_later(&execution_environments::load().unwrap(), later);
            monitor.set_environment_choice(choice);
        };
        turn(&mut monitor, false);
        assert!(!monitor.prefs().takes_later_environments());
        register("gh");
        let used = |monitor: &IssueMonitorState| -> Vec<String> {
            let store = execution_environments::load().unwrap();
            let list = monitor.prefs().followed_environments(&store).unwrap();
            list.into_iter().map(|entry| entry.tool).collect()
        };
        assert_eq!(used(&monitor), ["claude", "grok"]);
        assert!(!monitor.prefs().uses_sign_in("gh"));
        assert!(monitor.prefs().uses_sign_in("claude"));
        // Turning a new one on by hand is enough to use it.
        let mut chosen = monitor.clone();
        use_all_but(&mut chosen, ids(&["codex"]));
        assert_eq!(used(&chosen), ["claude", "grok", "gh"]);
        assert!(chosen.prefs().uses_sign_in("gh"));
        // Taking new ones again does not bring in the ones it missed.
        turn(&mut monitor, true);
        assert_eq!(used(&monitor), ["claude", "grok"]);
        assert!(monitor.prefs().takes_later_environments());
        assert!(!monitor.prefs().uses_sign_in("gh"));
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
            prefs.member_launch_candidate("m-codex"),
            pool.first().cloned()
        );
    }

    #[test]
    fn registered_agents_tiers_are_those_of_the_environment() {
        let mut prefs = roster_prefs();
        prefs.launch_auto = true;
        let tier_tools = |prefs: &IssueMonitorPrefs| -> Vec<(String, Option<String>)> {
            prefs.effective_launch_tiers()[0]
                .iter()
                .map(|profile| (profile.agent_id.clone(), profile.agent_member_id.clone()))
                .collect()
        };
        assert_eq!(
            tier_tools(&prefs),
            [("claude".to_string(), Some("m-claude".to_string()))]
        );
        prefs.execution_environments = listed(&[("codex", "codex")]);
        assert_eq!(
            tier_tools(&prefs),
            [
                ("codex".to_string(), Some("m-claude".to_string())),
                ("codex".to_string(), Some("m-codex".to_string())),
            ]
        );
    }

    #[test]
    fn automatic_tiers_try_environments_in_the_list_order() {
        let mut prefs = IssueMonitorPrefs {
            launch_auto: true,
            ..IssueMonitorPrefs::default()
        };
        let choose = |prefs: &IssueMonitorPrefs| {
            let holds = prefs.launch_admission_provider_quota_holds();
            prefs
                .select_auto_launch_profile(42, false, None, |pool| {
                    select_launch_profile(pool, &holds, None, NOW)
                })
                .map(|selection| selection.profile.agent_id)
        };
        assert_eq!(prefs.current_launch_tools(), ["codex", "claude"]);
        assert_eq!(choose(&prefs).as_deref(), Some("codex"));

        prefs.execution_environments = listed(&[("claude", "claude"), ("codex", "codex")]);
        assert_eq!(choose(&prefs).as_deref(), Some("claude"));
        prefs
            .provider_quota_holds
            .insert("claude".into(), LATER.into());
        assert_eq!(choose(&prefs).as_deref(), Some("codex"));

        prefs.provider_quota_holds.clear();
        prefs.execution_environments = listed(&[("codex", "codex")]);
        prefs
            .provider_quota_holds
            .insert("codex".into(), LATER.into());
        assert_eq!(choose(&prefs), None, "claude is not in the list");
    }

    #[test]
    fn the_saved_list_is_unique_per_tool_and_survives_a_round_trip() {
        let mut monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            IssueMonitorPrefs::default(),
        );
        assert!(monitor.set_execution_environments(listed(&[
            ("claude", "Claude Code"),
            ("claude:hermes", "hermes"),
            ("other", "claude"),
            ("", "codex"),
        ])));
        let prefs = monitor.prefs();
        assert_eq!(
            prefs.execution_environments,
            listed(&[
                ("claude", "claude"),
                ("claude:hermes", "hermes"),
                ("other", "claude"),
            ])
        );
        assert_eq!(
            prefs.environment_tools_in(None).unwrap(),
            ["claude", "hermes"],
            "a tool is tried once"
        );
        assert!(!monitor.set_execution_environments(prefs.execution_environments.clone()));

        let saved = serde_json::to_string(&prefs).unwrap();
        let restored: IssueMonitorPrefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            restored.execution_environments,
            prefs.execution_environments
        );
        // Settings saved before the list existed read as "never saved".
        let legacy = serde_json::to_string(&IssueMonitorPrefs::default()).unwrap();
        assert!(!legacy.contains("execution_environments"));
        let legacy: IssueMonitorPrefs = serde_json::from_str(&legacy).unwrap();
        assert!(legacy.execution_environments.is_empty());
    }
}
