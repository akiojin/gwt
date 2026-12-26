//! SPEC gui/theme-management FR-025: a person adds a task on the Tasks screen.
//! GitHub is written off the event loop, and the answer goes to the asking
//! client only.

use super::*;

impl AppRuntime {
    pub(super) fn add_task_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        task: gwt::task_registration::NewTask,
        queue: bool,
    ) -> Vec<OutboundEvent> {
        let reply = move |client: &str, added: Result<_, String>| {
            let (task, error) = match added {
                Ok(task) => (Some(Box::new(task)), None),
                Err(error) => (None, Some(error)),
            };
            OutboundEvent::reply(
                client,
                BackendEvent::TaskAdded {
                    request_id,
                    task,
                    error,
                },
            )
        };
        let project_root = context.project_root.clone();
        let project_key = context.project_key.clone();
        let client_factory = Arc::clone(&self.issue_client_factory);
        let proxy = self.proxy.for_project(context.clone());
        let client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let added = add(&project_root, &client_factory, &task);
            let number = added.as_ref().ok().map(|task| task.number);
            proxy.send(UserEvent::Dispatch(vec![reply(&client, added)]));
            let Some(number) = number else { return };
            // The same requests the screen sends for a task that exists, so
            // the queue is written on its one path.
            let event = if queue {
                FrontendEvent::SchedulerQueuePush {
                    issue_numbers: vec![number],
                    force: false,
                }
            } else {
                FrontendEvent::ListScheduler
            };
            proxy.send(UserEvent::Frontend {
                client_id: client,
                client_scope: Some(ClientScope::Project(project_key)),
                event,
                received_at: Instant::now(),
            });
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(
                &client_id,
                Err(format!("The request could not start: {error}. Try again.")),
            )],
        }
    }
}

fn add(
    project_root: &Path,
    client_factory: &RuntimeIssueClientFactory,
    task: &gwt::task_registration::NewTask,
) -> Result<gwt::task_registration::AddedTask, String> {
    let (owner, repo) = gwt::scheduler_worker::github_remote_owner_and_repo(project_root)
        .map_err(|error| {
            format!("Tasks are GitHub Issues, and this project has no GitHub repository to add them to: {error}")
        })?;
    let client =
        client_factory(&owner, &repo).map_err(|error| gwt::themes::ThemeRefusal::from(error).0)?;
    let cache = gwt_github::Cache::new(
        gwt::issue_cache::issue_cache_root_for_repo_path(project_root)
            .unwrap_or_else(|| gwt::issue_cache::issue_cache_root_for_repo_slug(&owner, &repo)),
    );
    let added = gwt::task_registration::add_task(client.as_ref(), &cache, task)
        .map_err(|refusal| refusal.0)?;
    if added.created {
        gwt::work_results::record_created(project_root, added.number);
    }
    Ok(added)
}
