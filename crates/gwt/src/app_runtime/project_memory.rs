//! SPEC lessons-semantic-search FR-036: the list of what this project's
//! agents learned, and the person's changes to it.
//!
//! The log is read off the event loop, only when the page asks, and the answer
//! goes to the asking client only.

use super::*;
use gwt::project_memory;
use gwt_core::project_memory::MemoryChange;

impl AppRuntime {
    pub(super) fn project_memory_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        query: String,
        limit: usize,
        change: Option<MemoryChange>,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            // A refused change comes with the list as it is now.
            let (forgotten, change_error) =
                match change.map(|change| project_memory::change(&project_root, &change)) {
                    Some(Err(error)) => (None, Some(error)),
                    Some(Ok(forgotten)) => (forgotten, None),
                    None => (None, None),
                };
            let (view, error) = match project_memory::load(&project_root, &query, limit) {
                Ok(view) => (Some(view), None),
                Err(error) => (None, Some(error)),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_client,
                BackendEvent::ProjectMemory {
                    request_id,
                    view,
                    forgotten,
                    change_error,
                    error,
                },
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            // The request never started: say so, so the page stops waiting.
            Err(error) => vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::ProjectMemory {
                    request_id,
                    view: None,
                    forgotten: None,
                    change_error: None,
                    error: Some(format!("The request could not start: {error}. Try again.")),
                },
            )],
        }
    }
}
