//! What one task has used in tokens, for its screen. The conversations are
//! read only when the screen asks, off the event loop.

use super::*;

impl AppRuntime {
    pub(super) fn task_tokens_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        issue_number: u64,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let reply = move |client: &str, read: std::io::Result<gwt::task_tokens::TaskTokens>| {
            let (tokens, error) = match read {
                Ok(tokens) => (Some(Box::new(tokens)), None),
                Err(error) => (
                    None,
                    Some(format!("The records could not be read: {error}")),
                ),
            };
            OutboundEvent::reply(
                client,
                BackendEvent::TaskTokens {
                    request_id,
                    issue_number,
                    tokens,
                    error,
                },
            )
        };
        let client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            let read = gwt::task_tokens::read(&project_root, issue_number);
            proxy.send(UserEvent::Dispatch(vec![reply(&client, read)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(&client_id, Err(std::io::Error::other(error)))],
        }
    }
}
