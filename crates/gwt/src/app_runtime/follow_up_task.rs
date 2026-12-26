//! The request behind `follow_up_task` (SPEC gui/task-conversation-screen
//! FR-027). GitHub is read and written off the event loop, and the answer goes
//! to the asking client only.

use super::*;

impl AppRuntime {
    pub(super) fn add_follow_up_task_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        issue_number: u64,
        text: String,
    ) -> Vec<OutboundEvent> {
        self.invalidate_issue_monitor_list(&context.project_root);
        let project_root = context.project_root.clone();
        let client_factory = Arc::clone(&self.issue_client_factory);
        let proxy = self.proxy.for_project(context.clone());
        let answer = move |result: Result<gwt::follow_up_task::FollowUpTask, String>| {
            let (created, title, message) = match result {
                Ok(made) => (
                    Some(made.issue.number.0),
                    Some(made.issue.title),
                    made.warning,
                ),
                Err(message) => (None, None, Some(message)),
            };
            OutboundEvent::reply(
                client_id.clone(),
                BackendEvent::FollowUpTaskResult {
                    request_id,
                    issue_number,
                    created,
                    title,
                    message,
                },
            )
        };
        let worker_answer = answer.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let made = follow_up(&project_root, &client_factory, issue_number, &text);
            proxy.send(UserEvent::Dispatch(vec![worker_answer(made)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![answer(Err(format!(
                "The request could not start: {error}. Try again."
            )))],
        }
    }
}

fn follow_up(
    project_root: &Path,
    client_factory: &RuntimeIssueClientFactory,
    issue_number: u64,
    text: &str,
) -> Result<gwt::follow_up_task::FollowUpTask, String> {
    let (owner, repo) = gwt::issue_monitor_worker::github_remote_owner_and_repo(project_root)
        .map_err(|error| format!("This project has no GitHub repository: {error}"))?;
    let client = client_factory(&owner, &repo).map_err(|error| error.to_string())?;
    let cache = gwt_github::Cache::new(
        gwt::issue_cache::issue_cache_root_for_repo_path(project_root)
            .unwrap_or_else(|| gwt::issue_cache::issue_cache_root_for_repo_slug(&owner, &repo)),
    );
    gwt::follow_up_task::add_follow_up_task(
        project_root,
        &cache,
        client.as_ref(),
        issue_number,
        text,
    )
}
