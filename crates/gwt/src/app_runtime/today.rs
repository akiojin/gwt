//! What the open projects finished today, for the list of projects
//! (project-list-screen FR-010). The records are read only when the list is
//! shown, off the event loop.

use gwt::protocol::TodayCount;

use super::*;

/// Add up what every project answered; one that did not answer is counted.
fn total(answers: &[Option<usize>]) -> TodayCount {
    TodayCount {
        count: answers.iter().flatten().sum(),
        unread_projects: answers.iter().filter(|answer| answer.is_none()).count(),
    }
}

fn read(roots: &[PathBuf]) -> (TodayCount, TodayCount) {
    let today = gwt::usage_collection::landed_local_today();
    let finished: Vec<_> = roots
        .iter()
        .map(|root| gwt::work_results::finished_since(root, today?).ok())
        .collect();
    let landed: Vec<_> = roots
        .iter()
        .map(|root| gwt::usage_collection::landed_metric_for_project(root).map(|(count, _)| count))
        .collect();
    (total(&finished), total(&landed))
}

impl AppRuntime {
    pub(super) fn today_events(&self, client_id: ClientId, request_id: u64) -> Vec<OutboundEvent> {
        let roots: Vec<_> = self
            .listed_tabs()
            .map(|tab| tab.project_root.clone())
            .collect();
        let unread = TodayCount {
            count: 0,
            unread_projects: roots.len(),
        };
        let reply = move |client: &str, (finished, landed)| {
            OutboundEvent::reply(
                client,
                BackendEvent::Today {
                    request_id,
                    finished,
                    landed,
                },
            )
        };
        let proxy = self.proxy.clone();
        let client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            proxy.send(UserEvent::Dispatch(vec![reply(&client, read(&roots))]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(_) => vec![reply(&client_id, (unread, unread))],
        }
    }
}
