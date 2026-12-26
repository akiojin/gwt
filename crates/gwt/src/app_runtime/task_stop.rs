//! Stopping one task as its screen asks (SPEC issue-monitor-autonomous-mode
//! FR-175): after the agent saved its work or now, and held or back in front.

use gwt::issue_monitor::{TaskStopHow, TaskStopNext};

use super::*;

const STARTED_BY_HAND: &str = "This agent was started by hand, so gwt cannot ask it to save its work first. Stop it now, or ask it to finish yourself.";
const NOBODY_WORKS: &str = "No agent works on this task any more.";

/// What the stop of a task's launch came to.
#[derive(Debug, Clone)]
pub(crate) struct TaskStopCompletion {
    pub context: ProjectContext,
    pub client_id: ClientId,
    pub request_id: u64,
    pub issue_number: u64,
    pub how: TaskStopHow,
    /// Whether the scheduler had an agent of its own on it.
    pub result: Result<bool, String>,
}

impl AppRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn stop_task_events(
        &mut self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        issue_number: u64,
        how: TaskStopHow,
        next: TaskStopNext,
        reason: Option<String>,
    ) -> Vec<OutboundEvent> {
        self.invalidate_issue_monitor_list(&context.project_root);
        let by_hand = !self.running_task_windows(context, issue_number).is_empty();
        let proxy = self.proxy.for_project(context.clone());
        let mut completion = TaskStopCompletion {
            context: context.clone(),
            client_id: client_id.clone(),
            request_id,
            issue_number,
            how,
            result: Ok(false),
        };
        let root = context.project_root.clone();
        // Process inspection, the shared store and GitHub all block.
        let spawn = self.blocking_tasks.try_spawn(move || {
            let reason = reason.as_deref();
            completion.result = match how {
                TaskStopHow::Keep => {
                    gwt::issue_monitor::keep_task_running(&root, issue_number).map(|()| true)
                }
                TaskStopHow::AfterSave | TaskStopHow::Now => {
                    match gwt::cli::stop_task_launch(&root, issue_number, how, next, reason) {
                        Ok(false) if !by_hand => Err(NOBODY_WORKS.to_string()),
                        Ok(false) if how == TaskStopHow::AfterSave => {
                            Err(STARTED_BY_HAND.to_string())
                        }
                        // Settled before its windows end, so their end does not
                        // bring the task back by itself.
                        Ok(false) => gwt::issue_monitor::settle_task_stopped_by_hand(
                            &root,
                            issue_number,
                            next,
                            reason,
                        )
                        .map(|()| false),
                        stopped => stopped,
                    }
                }
            };
            proxy.send(UserEvent::TaskStopComplete(Box::new(completion)));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![task_stop_reply(
                client_id,
                request_id,
                issue_number,
                Some(error.to_string()),
            )],
        }
    }

    pub(crate) fn task_stop_complete_events(
        &mut self,
        completion: TaskStopCompletion,
    ) -> Vec<OutboundEvent> {
        let TaskStopCompletion {
            context,
            client_id,
            request_id,
            issue_number,
            how,
            result,
        } = completion;
        if !self.project_context_is_current(&context) {
            return Vec::new();
        }
        let mut events = Vec::new();
        // The reviewer beside the launch, and every agent started by hand. The
        // launch itself is ended by the owner of its runtime.
        if how == TaskStopHow::Now && result.is_ok() {
            for window in self.running_task_windows(&context, issue_number) {
                events.extend(self.stop_window_events(&window));
            }
        }
        events.push(task_stop_reply(
            client_id.clone(),
            request_id,
            issue_number,
            result.err(),
        ));
        events.extend(self.project_force_stop_worker(&context, client_id, None));
        events
    }

    fn running_task_windows(&self, context: &ProjectContext, issue_number: u64) -> Vec<String> {
        let mut windows: Vec<_> = self
            .window_lookup
            .iter()
            .filter(|(id, address)| {
                self.project_context(&address.tab_id)
                    .is_some_and(|owner| owner.project_key == context.project_key)
                    && self.addressed_window(address).is_some_and(|window| {
                        window.linked_issue_number == Some(issue_number)
                            && crate::runtime_support::window_is_agent_pane(window)
                    })
                    && self.runtimes.get(*id).is_some_and(|runtime| {
                        !(runtime.exit_confirmed && runtime.status == WindowProcessStatus::Stopped)
                    })
            })
            .map(|(id, _)| id.clone())
            .collect();
        windows.sort();
        windows
    }
}

fn task_stop_reply(
    client_id: ClientId,
    request_id: u64,
    issue_number: u64,
    error: Option<String>,
) -> OutboundEvent {
    OutboundEvent::reply(
        client_id,
        BackendEvent::StopTaskResult {
            request_id,
            issue_number,
            error,
        },
    )
}
