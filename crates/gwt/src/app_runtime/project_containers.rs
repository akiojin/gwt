//! The containers of a project (docker-devcontainer-ui FR-030 to FR-033).
//! Docker and Git run off the event loop, and the answer goes to the asking
//! client only.

use super::*;
use gwt::containers::{self, ContainerChange, ContainerSeat, ContainersReply};

impl AppRuntime {
    /// The agents of this project whose seat runs in a container, with the id
    /// of their record. What service it is stands only there.
    pub(super) fn container_seats(&self, project_root: &Path) -> Vec<(String, ContainerSeat)> {
        let mut seats: Vec<_> = self
            .active_agent_sessions
            .values()
            .filter(|session| {
                session.runtime_target == gwt_agent::LaunchRuntimeTarget::Docker
                    && self
                        .tab(&session.tab_id)
                        .is_some_and(|tab| tab.project_root == project_root)
            })
            .map(|session| {
                (
                    session.session_id.clone(),
                    ContainerSeat {
                        name: session.display_name.clone(),
                        worktree: session.worktree_path.clone(),
                        service: None,
                    },
                )
            })
            .collect();
        seats.sort_by(|left, right| left.0.cmp(&right.0));
        seats
    }

    pub(super) fn container_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        change: Option<ContainerChange>,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        let seats = self.container_seats(&project_root);
        let sessions_dir = self.sessions_dir.clone();
        let proxy = self.proxy.for_project(context.clone());
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let reply = containers_reply(&project_root, &sessions_dir, seats, change.as_ref());
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_client,
                BackendEvent::Containers {
                    request_id,
                    reply: Box::new(reply),
                },
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::Containers {
                    request_id,
                    reply: Box::new(failed(format!(
                        "The request could not start: {error}. Try again."
                    ))),
                },
            )],
        }
    }
}

fn failed(error: String) -> ContainersReply {
    ContainersReply {
        error: Some(error),
        ..ContainersReply::default()
    }
}

fn containers_reply(
    project_root: &Path,
    sessions_dir: &Path,
    seats: Vec<(String, ContainerSeat)>,
    change: Option<&ContainerChange>,
) -> ContainersReply {
    let folders = match gwt::worktree_inventory::work_folders(project_root) {
        Ok(folders) => folders,
        Err(error) => return failed(format!("The project's folders could not be read. {error}")),
    };
    let seats: Vec<_> = seats
        .into_iter()
        .map(|(id, seat)| ContainerSeat {
            service: gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml")))
                .ok()
                .and_then(|session| session.docker_service),
            ..seat
        })
        .collect();
    match change {
        Some(change) => containers::change(&folders, &seats, change),
        None => containers::list(&folders, &seats),
    }
}
