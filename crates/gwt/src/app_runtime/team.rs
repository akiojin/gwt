//! SPEC team-work-on-github (Project settings > Team) and SPEC
//! request-task-sharing (Settings > System > My computers). The answer goes to
//! the asking client only.

use super::*;
use gwt::request_task_sharing::{own_machines, panel};

impl AppRuntime {
    pub(super) fn team_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        request: panel::Request,
    ) -> Vec<OutboundEvent> {
        let event = move |reply| BackendEvent::Team {
            request_id,
            reply: Box::new(reply),
        };
        self.answer_off_the_loop(
            client_id,
            context,
            move |root| event(panel::answer(root, &request)),
            move |error| {
                event(panel::Reply {
                    error: Some(error),
                    ..panel::Reply::default()
                })
            },
        )
    }

    pub(super) fn own_machines_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        request: own_machines::Request,
    ) -> Vec<OutboundEvent> {
        let event = move |reply| BackendEvent::OwnMachines {
            request_id,
            reply: Box::new(reply),
        };
        self.answer_off_the_loop(
            client_id,
            context,
            move |root| event(own_machines::answer(root, &request)),
            move |error| {
                event(own_machines::Reply {
                    error: Some(error),
                    ..own_machines::Reply::default()
                })
            },
        )
    }

    /// GitHub and git remotes are asked off the event loop.
    pub(super) fn answer_off_the_loop(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        answer: impl FnOnce(&Path) -> BackendEvent + Send + 'static,
        refused: impl FnOnce(String) -> BackendEvent,
    ) -> Vec<OutboundEvent> {
        let root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let event = OutboundEvent::reply(&reply_client, answer(&root));
            proxy.send(UserEvent::Dispatch(vec![event]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                &client_id,
                refused(format!("The request could not start: {error}. Try again.")),
            )],
        }
    }
}
