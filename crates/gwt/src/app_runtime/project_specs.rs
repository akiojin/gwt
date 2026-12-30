//! SPEC specs-screen: the Specs screen of a project.
//!
//! The screen asks for its own project's specs. Git is read off the event
//! loop, and the answer goes to the asking client only.

use super::*;
use gwt::project_specs::{load_claimed_specs, load_spec_detail, load_specs_view, SpecsRefusal};

impl AppRuntime {
    /// Read the list, one spec in full, or what one Issue takes care of.
    pub(super) fn project_spec_events(
        &self,
        client_id: ClientId,
        context: &ProjectContext,
        request_id: u64,
        spec: Option<String>,
        issue: Option<u64>,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            let event = specs_reply(&project_root, request_id, spec.as_deref(), issue);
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
                BackendEvent::SpecsError {
                    request_id,
                    message: format!("The request could not start: {error}. Try again."),
                    missing: false,
                },
            )],
        }
    }
}

fn specs_reply(
    project_root: &Path,
    request_id: u64,
    spec: Option<&str>,
    issue: Option<u64>,
) -> BackendEvent {
    let cache = || {
        gwt_github::Cache::new(
            gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root),
        )
    };
    let reply = match (spec, issue) {
        (None, Some(number)) => {
            let claims = cache()
                .load_summary(gwt_github::IssueNumber(number))
                .map(|issue| gwt::spec_assignments::spec_claims(&issue.body))
                .unwrap_or_default();
            load_claimed_specs(project_root, &claims)
                .map(|specs| BackendEvent::TaskSpecs { request_id, specs })
        }
        (None, None) => load_specs_view(project_root).map(|view| BackendEvent::Specs {
            request_id,
            view: Box::new(view),
        }),
        (Some(id), _) => {
            let github = gwt::scheduler_worker::github_remote_owner_and_repo(project_root).ok();
            let progress = |path: &str, criteria: &gwt::project_specs::SpecCriteria| {
                gwt::spec_assignments::spec_progress(project_root, &cache(), path, criteria)
            };
            load_spec_detail(project_root, id, github, progress).map(|view| {
                BackendEvent::SpecDetail {
                    request_id,
                    view: Box::new(view),
                }
            })
        }
    };
    reply.unwrap_or_else(|refusal| BackendEvent::SpecsError {
        request_id,
        message: refusal.message().to_string(),
        missing: matches!(refusal, SpecsRefusal::Missing(_)),
    })
}
