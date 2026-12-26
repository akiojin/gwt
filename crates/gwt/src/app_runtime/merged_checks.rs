//! What delivered tasks still wait for, and the user's own checks among them
//! (issue-completion-settlement FR-031, FR-032).

use super::*;

impl AppRuntime {
    /// The records are read only when a screen asks, off the event loop.
    pub(super) fn merged_checks_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        issue_number: Option<u64>,
    ) -> Vec<OutboundEvent> {
        let reply = move |read: Result<Vec<gwt::merged_checks::MergedTaskView>, String>| {
            let (tasks, error) = match read {
                Ok(tasks) => (tasks, None),
                Err(error) => (
                    Vec::new(),
                    Some(format!("The checks could not be read: {error}")),
                ),
            };
            OutboundEvent::reply(
                &client_id,
                BackendEvent::MergedChecks {
                    request_id,
                    issue_number,
                    tasks,
                    error,
                },
            )
        };
        let Some(state) = self.project_state(context) else {
            return Vec::new();
        };
        let items: Option<Vec<_>> = state
            .issue_monitor_inbox_cache
            .borrow()
            .as_ref()
            .map(|all| {
                all.iter()
                    .filter(|item| issue_number.is_none_or(|number| item.issue.number == number))
                    .filter(|item| gwt::merged_checks::awaits_checks(item))
                    .cloned()
                    .collect()
            });
        // Nothing read yet is not nothing to check.
        let Some(items) = items else {
            return vec![reply(Err("the tasks are not known yet".into()))];
        };
        if items.is_empty() {
            return vec![reply(Ok(Vec::new()))];
        }
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let worker_reply = reply.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let read = gwt::merged_checks::merged_checks(&project_root, &items);
            proxy.send(UserEvent::Dispatch(vec![worker_reply(
                read.map_err(|error| error.to_string()),
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(Err(error))],
        }
    }

    /// What the user's check says to the Project Manager.
    pub(super) fn merged_check_report(
        &self,
        context: &ProjectContext,
        issue_number: u64,
        criterion_id: &str,
        text: &str,
        works: bool,
        note: &str,
    ) -> Result<String, String> {
        let state = self.project_state(context);
        let inbox = state.map(|state| state.issue_monitor_inbox_cache.borrow());
        let items = inbox.as_ref().and_then(|inbox| inbox.as_deref());
        gwt::merged_checks::report(
            items.unwrap_or_default(),
            issue_number,
            criterion_id,
            text,
            works,
            note,
        )
    }
}
