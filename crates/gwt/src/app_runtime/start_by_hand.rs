//! "Start by hand" (launch-wizard FR-192): one press goes through the same
//! launch as every other start, without its steps.

use super::*;
use gwt::start_by_hand::{
    branch_choices, StartByHandAsk, StartByHandChoices, StartByHandTarget, StartByHandTool,
};

impl AppRuntime {
    /// What the sheet can offer, read off the event loop.
    pub(super) fn start_by_hand_choices_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        issue_number: Option<u64>,
        from_queue: bool,
    ) -> Vec<OutboundEvent> {
        let reply = move |choices: StartByHandChoices, error: Option<String>| {
            OutboundEvent::reply(
                &client_id,
                BackendEvent::StartByHandChoices {
                    request_id,
                    choices,
                    error,
                },
            )
        };
        let worker_reply = reply.clone();
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let installed = self.installed_tools();
        let cache = self.launch_wizard_cache.clone();
        let active = self.active_session_branches_for_tab(&context.tab_id);
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            let (_, tools) = wizard::issue_plan_tools(
                &project_root,
                issue_number.unwrap_or(0),
                &installed,
                from_queue,
            );
            let entries = gwt::branch_list::list_branch_inventory(&project_root);
            let error = entries
                .as_ref()
                .err()
                .map(|error| format!("The branches could not be read: {error}"));
            let (local_branches, remote_branches) =
                branch_choices(&entries.unwrap_or_default(), &active);
            let docker = !wizard::project_docker_services(&project_root).is_empty();
            let choices = StartByHandChoices {
                tools: tools.into_iter().map(tool_choice).collect(),
                local_branches,
                remote_branches,
                docker,
                docker_first: docker
                    && issue_number.is_some_and(|number| {
                        wizard::scheduler_starts_in_docker(&cache, &project_root, number)
                    }),
            };
            proxy.send(UserEvent::Dispatch(vec![worker_reply(choices, error)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(
                StartByHandChoices::default(),
                Some(error.to_string()),
            )],
        }
    }

    /// Start what the sheet says. The launch reports as every launch does; one
    /// that cannot open says why.
    pub(super) fn start_by_hand_events(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        ask: StartByHandAsk,
    ) -> Vec<OutboundEvent> {
        let queued = ask.queued_issue();
        let mut events = match self.open_start_by_hand(context, client_id, ask) {
            Ok(()) => self.handle_launch_wizard_action_for_client(
                context,
                Some(client_id),
                gwt::LaunchWizardAction::Submit,
            ),
            Err(error) => return wizard::start_by_hand_error(client_id, error),
        };
        let Some(issue_number) = queued else {
            return events;
        };
        // github-api-budget FR-006: the same answer `launch_now` gives the PM.
        // When it resets stands in the Hub state.
        if self.refresh_github_limit() {
            events.push(self.hub_state_broadcast());
        }
        if self.github_limit.borrow().is_some() {
            events.push(OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "warn".to_string(),
                    message: "GitHub's request limit is reached. This issue may not start until it resets.".to_string(),
                    issue_number: Some(issue_number),
                },
            ));
        }
        events
    }

    /// What the queue takes this task for.
    fn queued_issue_kind(&self, project_root: &Path, number: u64) -> gwt::LinkedIssueKind {
        self.project_state_for_root(project_root)
            .and_then(|state| {
                let inbox = state.scheduler_inbox_cache.borrow();
                let item = inbox
                    .iter()
                    .flatten()
                    .find(|item| item.issue.number == number);
                item.map(|item| gwt::scheduler::scheduler_linked_issue_kind(&item.issue))
            })
            .unwrap_or(gwt::LinkedIssueKind::Issue)
    }

    fn open_start_by_hand(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        ask: StartByHandAsk,
    ) -> Result<(), String> {
        if let Some(reason) = ask.refusal() {
            return Err(reason.to_string());
        }
        let tab = self
            .tab(&context.tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        if tab.kind != gwt::ProjectKind::Git {
            return Err("This folder is not under Git yet, so no agent can start in it.".into());
        }
        if tab.migration_pending {
            return Err("Change the layout of the folder first, then start again.".into());
        }
        if self
            .launch_wizard_for(context)
            .is_some_and(|session| session.wizard.is_starting())
        {
            return Err("Another start is still in progress. Try again when it is done.".into());
        }
        let project_root = tab.project_root.clone();
        let queued = ask.queued_issue();
        let issue = match ask.target {
            StartByHandTarget::Task => ask.issue_number,
            StartByHandTarget::OneOff | StartByHandTarget::Terminal => None,
        };
        let (place, tools) = match ask.target {
            StartByHandTarget::Terminal => Default::default(),
            _ => wizard::issue_plan_tools(
                &project_root,
                issue.unwrap_or(0),
                &self.installed_tools(),
                queued.is_some(),
            ),
        };
        let chosen = tools
            .iter()
            .find(|candidate| candidate.tool == ask.tool)
            .cloned();
        if let Some(reason) = chosen
            .as_ref()
            .and_then(|candidate| candidate.unavailable_reason.clone())
        {
            return Err(reason);
        }
        if ask.tool.is_some() && chosen.is_none() {
            return Err("This project does not use that tool any more.".into());
        }
        match issue {
            Some(number) => {
                let base = gwt::scheduler::scheduler_implementation_base_branch(&project_root)?;
                let kind = queued.map_or(gwt::LinkedIssueKind::Issue, |number| {
                    self.queued_issue_kind(&project_root, number)
                });
                self.open_knowledge_launch_wizard_for_base_branch(
                    &context.tab_id,
                    &project_root,
                    &base,
                    number,
                    kind,
                )?;
                if queued.is_some() {
                    self.work_as_the_queue_would(
                        context,
                        &project_root,
                        &base,
                        number,
                        kind,
                        ask.branch.as_deref(),
                    );
                }
            }
            None => self.open_start_work_for_project(&context.tab_id, &project_root)?,
        }
        let session = self
            .launch_wizard_for_mut(context)
            .ok_or_else(|| "The start could not be prepared. Try again.".to_string())?;
        let wizard = &mut session.wizard;
        if issue.is_some() {
            wizard.enable_issue_plan(place, tools);
        }
        wizard.start_in_one_go(&ask, chosen);
        if let Some(error) = wizard.error.take() {
            self.take_launch_wizard(context);
            return Err(error);
        }
        session.auto_submit_after_runtime_resolution = Some(client_id.to_string());
        Ok(())
    }
}

fn tool_choice(candidate: gwt::LaunchWizardToolCandidate) -> StartByHandTool {
    let agent = candidate
        .tool
        .as_deref()
        .and_then(gwt_agent::resolve_agent_id);
    StartByHandTool {
        name: match (&agent, &candidate.tool) {
            (Some(agent), _) => agent.display_name().to_string(),
            (None, Some(tool)) => tool.clone(),
            (None, None) => "gwt picks".to_string(),
        },
        note: agent
            .and_then(|agent| agent.safety_hooks_notice())
            .map(Into::into),
        tool: candidate.tool,
        unavailable: candidate.unavailable_reason,
    }
}
