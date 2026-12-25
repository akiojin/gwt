//! Writing to GitHub with gwt's App.
//!
//! In a project set to "gwt's App" (FR-028), `gwtd` finds out which project
//! the caller belongs to and gets the App's token for its repository. The
//! token lives one hour and is kept only in the OS credential store. When it
//! cannot be had, the write stops (FR-013).

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use gwt_core::github_identity::{GitHubCall, GitHubCredential, GitHubIdentity};

use super::{
    engine::{path_or_default, Engine, TokenUse},
    github::{GitHubApps, GITHUB_API},
    keys::OsSecretStore,
    seat,
    worker::unix_now,
};

/// How long an answer about the project is used again in one process.
const REREAD_AFTER: Duration = Duration::from_secs(2);

/// This process does gwt's own work, whoever started it.
static SERVICE: AtomicBool = AtomicBool::new(false);

/// Who writes, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    /// gwt's own work, not something an agent asked for.
    pub service: bool,
    pub repository: String,
}

/// The daemon calls this: it may have been started from an agent's terminal,
/// but its work is gwt's own.
pub fn act_as_gwtd() {
    SERVICE.store(true, Ordering::Release);
}

/// Let every `gh` this `gwtd` starts write with the App where it should.
/// Called before any thread starts, because it changes the environment.
pub fn install(root: PathBuf) {
    for name in gwt_core::github_identity::TOKEN_VARIABLES {
        if std::env::var_os(name)
            .is_some_and(|value| value == gwt_core::github_identity::SEAT_TOKEN)
        {
            std::env::remove_var(name);
        }
    }
    gwt_core::github_identity::install(Arc::new(ProcessIdentity {
        root,
        known: Mutex::new(None),
    }));
}

/// Let the branches that the running gwt pushes by itself carry the App.
/// What the person does on the screen stays theirs.
pub fn install_for_window() {
    gwt_core::github_identity::install(Arc::new(WindowIdentity));
}

struct WindowIdentity;

impl GitHubIdentity for WindowIdentity {
    fn account(&self) -> Option<String> {
        None
    }

    fn credential(&self, _: &GitHubCall) -> Result<Option<GitHubCredential>, String> {
        Ok(None)
    }

    fn git_environment(&self, directory: &Path) -> Result<Vec<(String, String)>, String> {
        writer_for(directory, true)?.map_or(Ok(Vec::new()), |writer| {
            seat::git_environment(&writer.repository, true)
        })
    }
}

struct ProcessIdentity {
    root: PathBuf,
    known: Mutex<Option<Known>>,
}

struct Known {
    at: Instant,
    service: bool,
    writer: Result<Option<Writer>, String>,
}

impl ProcessIdentity {
    fn writer(&self) -> Result<Option<Writer>, String> {
        let mut known = self
            .known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let service = SERVICE.load(Ordering::Acquire);
        match &*known {
            Some(known) if known.service == service && known.at.elapsed() < REREAD_AFTER => {
                known.writer.clone()
            }
            _ => {
                let writer = writer_for(&self.root, service);
                *known = Some(Known {
                    at: Instant::now(),
                    service,
                    writer: writer.clone(),
                });
                writer
            }
        }
    }
}

impl GitHubIdentity for ProcessIdentity {
    fn account(&self) -> Option<String> {
        let writer = self.writer().ok()??;
        let ledger = super::load(&super::ledger_path()).ok()?;
        let app = ledger.active(&writer.repository)?.app.as_ref()?;
        Some(account_name(app.app_id))
    }

    fn credential(&self, call: &GitHubCall) -> Result<Option<GitHubCredential>, String> {
        let Some(writer) = self.writer()? else {
            return Ok(None);
        };
        // The App is installed for this project's repository. Another one,
        // such as gwt's own when a problem is reported, is not switched.
        if call
            .repository
            .as_ref()
            .is_some_and(|named| !named.eq_ignore_ascii_case(&writer.repository))
        {
            return Ok(None);
        }
        let use_ = if writer.service {
            TokenUse::Service
        } else {
            TokenUse::Operate
        };
        token(&writer, use_).map(|token| Some(GitHubCredential { token }))
    }

    fn git_environment(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
        self.writer()?.map_or(Ok(Vec::new()), |writer| {
            seat::git_environment(&writer.repository, writer.service)
        })
    }
}

/// Whether this process writes with the App from `root`, and where. It does
/// gwt's own work when `service` is set. An agent belongs to the project it was started in,
/// wherever it changes to. `Ok(None)` means the person's login, as always.
pub fn writer_for(root: &Path, service: bool) -> Result<Option<Writer>, String> {
    let ledger = super::load(&super::ledger_path()).map_err(|error| error.to_string())?;
    if ledger.projects.is_empty() {
        return Ok(None);
    }
    let seat = if service { Ok(None) } else { seat_session() };
    let root = match &seat {
        Ok(Some(session)) => session
            .project_state_root
            .as_deref()
            .unwrap_or(&session.worktree_path),
        _ => root,
    };
    let key = gwt_core::paths::project_scope_hash(root).to_string();
    let Some(project) = ledger.projects.get(&key) else {
        return Ok(None);
    };
    // A session gwt does not know could belong to any project.
    let service = seat?.is_none();
    Ok(Some(Writer {
        service,
        repository: project.repository.clone(),
    }))
}

const UNKNOWN_SEAT: &str = "gwt does not know this session, so nothing was written to GitHub.";

/// The agent session this process was started from, if any.
fn seat_session() -> Result<Option<gwt_agent::Session>, String> {
    let Ok(id) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV) else {
        return Ok(None);
    };
    let id = id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    load_session(id)
        .map(Some)
        .map_err(|_| UNKNOWN_SEAT.to_string())
}

fn load_session(id: &str) -> std::io::Result<gwt_agent::Session> {
    gwt_agent::Session::load(&gwt_core::paths::gwt_sessions_dir().join(format!("{id}.toml")))
}

fn account_name(app_id: u64) -> String {
    format!("app-{app_id}")
}

/// The token of `writer`'s App for `use_`.
pub fn token(writer: &Writer, use_: TokenUse) -> Result<String, String> {
    Engine {
        ledger_path: path_or_default(None),
        keys: &OsSecretStore::APPS,
        github: GitHubApps::new(GITHUB_API)?,
        usable: seat::usable_here,
        login: || None,
        now: unix_now(),
    }
    .token(&writer.repository, use_)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_apps::{save, AppLedger, AppProject};

    /// FR-010, FR-028: only a switched project writes with the App, and the
    /// session decides which project it is, not the working directory. It
    /// needs no registered agent.
    #[test]
    fn the_session_decides_which_project_writes() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (project, elsewhere) = (home.path().join("project"), home.path().join("elsewhere"));
        for dir in [&project, &elsewhere] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let no_session =
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        assert_eq!(writer_for(&project, false), Ok(None), "no App at all");

        let key = gwt_core::paths::project_scope_hash(&project).to_string();
        let ledger = AppLedger {
            projects: [(
                key,
                AppProject {
                    repository: "octo/tool".into(),
                },
            )]
            .into(),
            ..Default::default()
        };
        save(&crate::github_apps::ledger_path(), &ledger).unwrap();
        let service = |root: &Path, service| {
            writer_for(root, service).map(|writer| writer.map(|writer| writer.service))
        };
        assert_eq!(service(&project, false), Ok(Some(true)), "gwt itself");
        assert_eq!(service(&elsewhere, false), Ok(None));
        drop(no_session);

        let session = gwt_agent::Session::new(&project, "work/one", gwt_agent::AgentId::ClaudeCode);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            &session.id,
        );
        assert!(service(&project, false).is_err(), "an unknown session");
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert_eq!(service(&project, false), Ok(Some(false)));
        assert_eq!(service(&elsewhere, false), Ok(Some(false)));
        assert_eq!(service(&project, true), Ok(Some(true)));
    }
}
