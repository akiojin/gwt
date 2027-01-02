//! Issue #7643 (SPEC #7007 T-025): the Themes screen of a project.
//!
//! The screen asks for the themes of its own project; the host resolves the
//! repository from the project, never from the client. GitHub is read and
//! written off the event loop, and the answer goes to the asking client only.

use super::*;

/// The screen offers no more than this, which covers 10,000 open Issues.
const MAX_FURTHER: usize = 9;

/// What the project page asked about its themes.
pub(super) enum ThemeRequest {
    Read,
    Delete(u64),
    Change(u64, gwt::themes::ThemeChange),
}

impl AppRuntime {
    /// Carry out one request and answer with the themes as they are then.
    pub(super) fn theme_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        further: usize,
        request: ThemeRequest,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        let client_factory = Arc::clone(&self.issue_client_factory);
        let proxy = self.proxy.for_project(context.clone());
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let event = match theme_request(&project_root, &client_factory, further, &request) {
                Ok(view) => BackendEvent::Themes {
                    request_id,
                    view: Box::new(view),
                },
                Err(refusal) => BackendEvent::ThemeError {
                    request_id,
                    message: refusal.0,
                },
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_client,
                event,
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            // The request never started: say so, so the screen stops waiting.
            Err(error) => vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::ThemeError {
                    request_id,
                    message: format!("The request could not start: {error}. Try again."),
                },
            )],
        }
    }
}

pub(super) fn theme_request(
    project_root: &Path,
    client_factory: &RuntimeIssueClientFactory,
    further: usize,
    request: &ThemeRequest,
) -> Result<gwt::themes::ThemesView, gwt::themes::ThemeRefusal> {
    let (owner, repo) = gwt::scheduler_worker::github_remote_owner_and_repo(project_root)
        .map_err(|error| {
            gwt::themes::ThemeRefusal(format!(
                "Themes are GitHub Issues, and this project has no GitHub repository to read them from: {error}"
            ))
        })?;
    let client = client_factory(&owner, &repo)?;
    client.read_themes_further(further.min(MAX_FURTHER));
    let cache = gwt_github::Cache::new(
        gwt::issue_cache::issue_cache_root_for_repo_path(project_root)
            .unwrap_or_else(|| gwt::issue_cache::issue_cache_root_for_repo_slug(&owner, &repo)),
    );
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut view = match request {
        ThemeRequest::Read => gwt::themes::load_themes_view(client.as_ref(), now),
        ThemeRequest::Delete(number) => {
            gwt::themes::delete_theme(client.as_ref(), &cache, *number, now)
        }
        ThemeRequest::Change(number, change) => gwt::themes::change_theme(
            client.as_ref(),
            &cache,
            project_root,
            *number,
            change,
            gwt::scheduler::AgentAssignmentDecider::User,
        ),
    }?;
    if let Err(error) = gwt::themes::attach_local_theme_sources(&mut view, project_root) {
        tracing::warn!(%error, "local theme conversation links could not be loaded");
    }
    view.completed_today = gwt::usage_collection::landed_local_today()
        .and_then(|today| gwt::work_results::finished_since(project_root, today).ok());
    Ok(view)
}
