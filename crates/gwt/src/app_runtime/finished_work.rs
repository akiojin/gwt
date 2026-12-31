//! What finished in a project and how, for the Tasks screen
//! (issue-window-sole-work-surface FR-065, FR-066). The records are read only
//! when the screen asks, off the event loop.

use super::*;

impl AppRuntime {
    pub(super) fn finished_work_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let reply = move |client: &str, read: std::io::Result<gwt::work_results::FinishedWork>| {
            let (work, error) = match read {
                Ok(work) => (work, None),
                Err(error) => (
                    Default::default(),
                    Some(format!("The records could not be read: {error}")),
                ),
            };
            OutboundEvent::reply(
                client,
                BackendEvent::FinishedWork {
                    request_id,
                    work: Box::new(work),
                    error,
                },
            )
        };
        let client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            let read = gwt::work_results::finished_work(&project_root);
            proxy.send(UserEvent::Dispatch(vec![reply(&client, read)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(&client_id, Err(std::io::Error::other(error)))],
        }
    }
}
