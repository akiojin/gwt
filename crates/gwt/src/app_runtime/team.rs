//! SPEC team-work-on-github: Project settings > Team. The answer goes to the
//! asking client only.

use super::*;
use gwt::request_task_sharing::panel::{answer, Reply, Request};

impl AppRuntime {
    /// GitHub is asked off the event loop.
    pub(super) fn team_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        request: Request,
    ) -> Vec<OutboundEvent> {
        let root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let event = move |client_id: &ClientId, reply: Reply| {
            OutboundEvent::reply(
                client_id,
                BackendEvent::Team {
                    request_id,
                    reply: Box::new(reply),
                },
            )
        };
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let reply = answer(&root, &request);
            proxy.send(UserEvent::Dispatch(vec![event(&reply_client, reply)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![event(
                &client_id,
                Reply {
                    error: Some(format!("The request could not start: {error}. Try again.")),
                    ..Reply::default()
                },
            )],
        }
    }
}
