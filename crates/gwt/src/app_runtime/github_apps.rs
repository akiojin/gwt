//! gwt's GitHub App on the settings screens
//! (github-identity-separation FR-028 to FR-048).

use gwt::github_apps::{
    self as apps, engine::NextStep, keys, web, worker, GithubAppsAction, GithubAppsView,
};

use super::*;

impl AppRuntime {
    /// Answer one request. `project` is the connection's own project; a
    /// connection without one names an open project instead. `person` asks
    /// about the App of the person's own account.
    pub(super) fn github_apps_events(
        &self,
        client_id: &ClientId,
        project: Option<PathBuf>,
        project_key: Option<String>,
        person: bool,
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
            let event = github_apps_event(root.as_deref(), answer_key, person, action);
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
    person: bool,
    action: GithubAppsAction,
) -> BackendEvent {
    let repository = root
        .and_then(|root| gwt::issue_monitor_worker::github_remote_owner_and_repo(root).ok())
        .map(|(owner, name)| format!("{owner}/{name}"))
        .unwrap_or_default();
    let scope = root.map(|root| gwt_core::paths::project_scope_hash(root).to_string());
    // The worker takes no repository as the person's own account.
    let answer = match person {
        true => perform(action, None, None),
        false => perform(action, Some(&repository), scope.as_deref()),
    };
    let (open, error) = match answer {
        Ok(open) => (open, None),
        Err(error) => (None, Some(error)),
    };
    // Read after the request, so the answer shows what it changed.
    let (view, error) = match apps::load(&apps::ledger_path()) {
        Ok(ledger) => (
            Some(Box::new(GithubAppsView::build(
                &ledger,
                &repository,
                scope.as_deref(),
                keys::unavailable(),
                worker::unix_now(),
            ))),
            error,
        ),
        Err(unreadable) => (None, error.or(Some(unreadable.to_string()))),
    };
    BackendEvent::GithubApps {
        project_key,
        view,
        open,
        error,
    }
}

/// Run `action` for the project's `repository`, or without one for the person's
/// own account. Returns the page the browser opens next, if any.
fn perform(
    action: GithubAppsAction,
    repository: Option<&str>,
    project: Option<&str>,
) -> Result<Option<String>, String> {
    if repository == Some("") {
        match action {
            GithubAppsAction::SetUp | GithubAppsAction::AddKey => {
                return Err("The project has no GitHub repository.".to_string())
            }
            GithubAppsAction::Find => return Ok(None),
            _ => {}
        }
    }
    let repository = repository.unwrap_or_default();
    let request = match action {
        GithubAppsAction::Read => return Ok(None),
        GithubAppsAction::SetUp => {
            key_store()?;
            worker::Request::Begin {
                repository: repository.to_string(),
                project_key: project.map(str::to_string),
            }
        }
        GithubAppsAction::Find => worker::Request::Find {
            repository: repository.to_string(),
        },
        GithubAppsAction::AddKey => {
            key_store()?;
            return open_key(repository, project).map(Some);
        }
        GithubAppsAction::Check { record_id } => {
            let ledger = apps::load(&apps::ledger_path()).map_err(|error| error.to_string())?;
            let repository = or_person(&ledger, repository);
            let here = ledger.active(repository).map(|record| &record.record_id);
            match record_id.as_ref().or(here) {
                Some(record_id) => worker::Request::Check {
                    record_id: record_id.clone(),
                    repository: (here == Some(record_id)).then(|| repository.to_string()),
                },
                None => return Ok(None),
            }
        }
        GithubAppsAction::Remove { record_id } => worker::Request::Remove { record_id },
        GithubAppsAction::ForgetKey { record_id } => worker::Request::ForgetKey { record_id },
        GithubAppsAction::RetryRemoval { record_id } => worker::Request::Advance { record_id },
        GithubAppsAction::ConfirmDeleted { record_id } => {
            worker::Request::ConfirmDeleted { record_id }
        }
        GithubAppsAction::KeepRegistration { record_id } => {
            worker::Request::KeepRegistration { record_id }
        }
        GithubAppsAction::SetIdentity { identity } => {
            let project_key = project.ok_or("Open the project first.")?.to_string();
            match identity {
                apps::Identity::App => {
                    key_store()?;
                    worker::Request::UseApp {
                        project_key,
                        repository: repository.to_string(),
                    }
                }
                apps::Identity::Login => worker::Request::UseLogin { project_key },
            }
        }
    };
    let answer = worker::call(&request);
    // A removal that met a fault goes on by itself.
    worker::continue_removals();
    if let Some(error) = answer.error {
        return Err(error);
    }
    match answer.next {
        Some(NextStep::Register(form)) => web::open(form).map(Some),
        Some(NextStep::Open { url }) => Ok(Some(url)),
        Some(NextStep::AddKey) => open_key(repository, project).map(Some),
        Some(NextStep::Ready) | None => Ok(None),
    }
}

fn or_person<'a>(ledger: &'a apps::AppLedger, repository: &'a str) -> &'a str {
    match repository {
        "" => ledger.person.as_deref().unwrap_or_default(),
        named => named,
    }
}

fn open_key(repository: &str, project: Option<&str>) -> Result<String, String> {
    let ledger = apps::load(&apps::ledger_path()).map_err(|error| error.to_string())?;
    let repository = or_person(&ledger, repository);
    let known = ledger.active(repository).and_then(|record| {
        let app = record.app.as_ref()?;
        Some(web::KnownApp {
            app_id: app.app_id,
            name: app.name.clone(),
            url: record.settings_url(""),
        })
    });
    web::open_key(repository, project, known)
}

/// An App is useless on a computer that cannot keep its key.
fn key_store() -> Result<(), String> {
    keys::unavailable().map_or(Ok(()), Err)
}
