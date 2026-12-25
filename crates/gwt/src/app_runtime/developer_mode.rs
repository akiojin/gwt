//! SPEC developer-mode: the settings screen turns the detailed records on and
//! off and reads a capture. The answer goes to the asking client only.

use super::*;
use gwt::perf::developer::{answer, Request};

impl AppRuntime {
    /// The settings file and a long capture are read off the event loop.
    pub(super) fn developer_mode_events(
        &self,
        client_id: ClientId,
        request_id: u64,
        request: Request,
    ) -> Vec<OutboundEvent> {
        let proxy = self.proxy.clone();
        self.blocking_tasks.spawn(move || {
            let reply = Box::new(answer(request));
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                client_id,
                BackendEvent::DeveloperMode { request_id, reply },
            )]));
        });
        Vec::new()
    }
}
