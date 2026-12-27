//! The note the user leaves for the agent that starts on a task
//! (issue-window-sole-work-surface FR-072).

use super::*;

impl AppRuntime {
    /// Read the note, or keep `text` as the new one, off the event loop.
    pub(super) fn start_note_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        issue_number: u64,
        text: Option<String>,
    ) -> Vec<OutboundEvent> {
        let reply = move |answer: Result<Option<gwt::start_note::StartNote>, String>| {
            let (note, error) = match answer {
                Ok(note) => (note, None),
                Err(error) => (None, Some(error)),
            };
            OutboundEvent::reply(
                &client_id,
                BackendEvent::StartNote {
                    request_id,
                    issue_number,
                    note,
                    error,
                },
            )
        };
        let worker_reply = reply.clone();
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let spawn = self.blocking_tasks.try_spawn(move || {
            let answer = match text {
                Some(text) => gwt::start_note::save(
                    &project_root,
                    issue_number,
                    &text,
                    gwt_core::timestamp::UtcTimestamp::now(),
                ),
                None => gwt::start_note::load(&project_root, issue_number),
            };
            proxy.send(UserEvent::Dispatch(vec![worker_reply(
                answer.map_err(|error| error.to_string()),
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(Err(error.to_string()))],
        }
    }
}
