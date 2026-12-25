//! The agents' own GitHub Apps on the settings screen
//! (github-identity-separation FR-032 to FR-047).

use gwt::github_apps::{
    self as apps, engine::NextStep, keys, web, worker, AppHolder, GithubAppsAction, GithubAppsView,
};

use super::*;

impl AppRuntime {
    /// Answer one request. `project` is the connection's own project; a
    /// connection without one names an open project instead.
    pub(super) fn github_apps_events(
        &self,
        client_id: &ClientId,
        project: Option<PathBuf>,
        project_key: Option<String>,
        action: GithubAppsAction,
    ) -> Vec<OutboundEvent> {
        let root = project.or_else(|| {
            let key = project_key.as_deref()?;
            self.tabs.iter().find_map(|tab| {
                (self.project_key_for_tab(&tab.id)?.as_str() == key)
                    .then(|| tab.project_root.clone())
            })
        });
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        let answer_key = project_key.clone();
        // GitHub and the credential store answer in their own time.
        match self.blocking_tasks.try_spawn(move || {
            let event = github_apps_event(root.as_deref(), answer_key, action);
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                reply_to, event,
            )]));
        }) {
            Ok(_) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                client_id.clone(),
                BackendEvent::GithubApps {
                    project_key,
                    view: None,
                    open: None,
                    error: Some(error.to_string()),
                },
            )],
        }
    }
}

fn github_apps_event(
    root: Option<&Path>,
    project_key: Option<String>,
    action: GithubAppsAction,
) -> BackendEvent {
    let repository = root
        .and_then(|root| gwt::issue_monitor_worker::github_remote_owner_and_repo(root).ok())
        .map(|(owner, name)| format!("{owner}/{name}"))
        .unwrap_or_default();
    let scope = root.map(|root| gwt_core::paths::project_scope_hash(root).to_string());
    let members = apps::known_holders();
    let (open, error) = match members
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|holders| perform(action, &repository, scope.as_deref(), holders))
    {
        Ok(open) => (open, None),
        Err(error) => (None, Some(error)),
    };
    // Read after the request, so the answer shows what it changed.
    let view = members.and_then(|holders| {
        let ledger = apps::load(&apps::ledger_path()).map_err(|error| error.to_string())?;
        Ok(GithubAppsView::build(
            &ledger,
            &repository,
            scope.as_deref(),
            &holders,
            keys::unavailable(),
            worker::unix_now(),
        ))
    });
    let (view, error) = match view {
        Ok(view) => (Some(Box::new(view)), error),
        Err(unreadable) => (None, error.or(Some(unreadable))),
    };
    BackendEvent::GithubApps {
        project_key,
        view,
        open,
        error,
    }
}

/// Run `action` and return the page the browser opens next, if any.
fn perform(
    action: GithubAppsAction,
    repository: &str,
    project: Option<&str>,
    holders: &[(AppHolder, String)],
) -> Result<Option<String>, String> {
    let request = match action {
        GithubAppsAction::Read => return Ok(None),
        GithubAppsAction::SetUp { holder } => {
            if let Some(reason) = keys::unavailable() {
                return Err(reason);
            }
            let label = holders
                .iter()
                .find(|(known, _)| *known == holder)
                .map(|(_, label)| label.clone())
                .ok_or("This agent no longer exists.")?;
            worker::Request::Begin {
                holder,
                label,
                repository: repository.to_string(),
            }
        }
        GithubAppsAction::Check { holder } => {
            let ledger = apps::load(&apps::ledger_path()).map_err(|error| error.to_string())?;
            match ledger.active(&holder) {
                Some(record) => worker::Request::Check {
                    record_id: record.record_id.clone(),
                    repository: (!repository.is_empty()).then(|| repository.to_string()),
                },
                None => return Ok(None),
            }
        }
        GithubAppsAction::RetryRemoval { record_id } => worker::Request::Advance { record_id },
        GithubAppsAction::ConfirmDeleted { record_id } => {
            worker::Request::ConfirmDeleted { record_id }
        }
        GithubAppsAction::KeepRegistration { record_id } => {
            worker::Request::KeepRegistration { record_id }
        }
        GithubAppsAction::SetIdentity { separate } => {
            let project_key = project.ok_or("Open the project first.")?.to_string();
            if separate {
                if let Some(reason) = keys::unavailable() {
                    return Err(reason);
                }
                worker::Request::Separate {
                    project_key,
                    repository: repository.to_string(),
                    holders: holders.to_vec(),
                }
            } else {
                worker::Request::Rejoin { project_key }
            }
        }
    };
    let answer = worker::call(&request);
    if let Some(error) = answer.error {
        return Err(error);
    }
    match answer.next {
        Some(NextStep::Register(form)) => web::open(form).map(Some),
        Some(NextStep::Open { url }) => Ok(Some(url)),
        Some(NextStep::Ready) | None => Ok(None),
    }
}
