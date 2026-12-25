//! Writing to GitHub as the agent, the PM or gwt itself.
//!
//! In a project set to "one identity for each agent" (FR-028), `gwtd` finds
//! out who asked, and gets that App's token for the project's repository. The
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
    AppHolder,
};

/// How long an answer about the project is used again in one process.
const REREAD_AFTER: Duration = Duration::from_secs(2);

/// This process does gwt's own work, whoever started it.
static SERVICE: AtomicBool = AtomicBool::new(false);

/// Who writes, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    pub holder: AppHolder,
    pub repository: String,
}

/// The daemon calls this: it may have been started from an agent's terminal,
/// but its work is gwt's own.
pub fn act_as_gwtd() {
    SERVICE.store(true, Ordering::Release);
}

/// Let every `gh` this `gwtd` starts write with the right identity.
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

/// Let the branches that the running gwt pushes by itself carry gwt's own App.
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
        let app = ledger.active(&writer.holder)?.app.as_ref()?;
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
        token(&writer, TokenUse::Operate).map(|token| Some(GitHubCredential { token }))
    }

    fn git_environment(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
        self.writer()?.map_or(Ok(Vec::new()), |writer| {
            seat::git_environment(&writer.repository, writer.holder == AppHolder::Gwtd)
        })
    }
}

/// Who writes from `root` in this process, which does gwt's own work when
/// `service` is set. An agent belongs to the project it was started in,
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
    let holder = match &seat {
        Err(unknown) => return Err(unknown.clone()),
        Ok(None) => AppHolder::Gwtd,
        Ok(Some(session)) if crate::session_launch::session_is_pm(root, &session.id) => {
            AppHolder::Pm
        }
        Ok(Some(session)) => AppHolder::Member {
            member_id: session.agent_member_id.clone().ok_or(UNKNOWN_SEAT)?,
        },
    };
    Ok(Some(Writer {
        holder,
        repository: project.repository.clone(),
    }))
}

const UNKNOWN_SEAT: &str =
    "gwt does not know which agent this session belongs to, so nothing was written to GitHub.";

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

/// How one agent writes a Discussion post.
pub struct Voice {
    pub token: String,
    pub budget: gwt_core::github_budget::BudgetLedger,
}

/// The identity a Board post of `session` goes out with. A post of nobody that
/// is known here is gwt's own. `Ok(None)` means the login of the caller.
pub fn speaker(root: &Path, session: Option<&str>) -> Result<Option<Voice>, String> {
    let Some(mut writer) = writer_for(root, true)? else {
        return Ok(None);
    };
    writer.holder = speaker_of(root, session);
    let token = token(&writer, TokenUse::Discuss)?;
    let account = super::load(&super::ledger_path())
        .map_err(|error| error.to_string())?
        .active(&writer.holder)
        .and_then(|record| record.app.as_ref())
        .map(|app| account_name(app.app_id))
        .ok_or("the App is gone")?;
    let budgets = gwt_core::paths::gwt_home().join(gwt_core::github_budget::BUDGET_DIR_NAME);
    Ok(Some(Voice {
        token,
        budget: gwt_core::github_budget::BudgetLedger::at(&budgets.join(account)),
    }))
}

fn speaker_of(root: &Path, session: Option<&str>) -> AppHolder {
    let Some(session) = session
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
        .and_then(|id| load_session(id).ok())
    else {
        return AppHolder::Gwtd;
    };
    if crate::session_launch::session_is_pm(root, &session.id) {
        return AppHolder::Pm;
    }
    session
        .agent_member_id
        .map_or(AppHolder::Gwtd, |member_id| AppHolder::Member { member_id })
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
        now: unix_now(),
    }
    .token(&writer.holder, &writer.repository, use_)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_apps::{save, AppLedger, SeparatedProject};

    /// FR-010, FR-028: only a switched project is asked for another identity,
    /// and the session decides which one, not the working directory.
    #[test]
    fn the_session_decides_who_writes() {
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
                SeparatedProject {
                    repository: "octo/tool".into(),
                },
            )]
            .into(),
            ..Default::default()
        };
        save(&crate::github_apps::ledger_path(), &ledger).unwrap();
        let holder = |root: &Path, service| {
            writer_for(root, service).map(|writer| writer.map(|writer| writer.holder))
        };
        assert_eq!(holder(&project, false), Ok(Some(AppHolder::Gwtd)));
        assert_eq!(holder(&elsewhere, false), Ok(None));
        drop(no_session);

        let mut session =
            gwt_agent::Session::new(&project, "work/one", gwt_agent::AgentId::ClaudeCode);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            &session.id,
        );
        assert!(holder(&project, false).is_err(), "an unknown session");
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert!(holder(&project, false).is_err(), "a session of nobody");
        session.agent_member_id = Some("sage".into());
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let sage = AppHolder::Member {
            member_id: "sage".into(),
        };
        assert_eq!(holder(&project, false), Ok(Some(sage.clone())));
        assert_eq!(holder(&elsewhere, false), Ok(Some(sage)));
        assert_eq!(holder(&project, true), Ok(Some(AppHolder::Gwtd)));
    }

    /// FR-007: a post belongs to the agent of its session, else to gwt.
    #[test]
    fn a_post_is_spoken_by_its_agent() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        assert!(speaker(&root, None).unwrap().is_none(), "not switched");
        let mut session =
            gwt_agent::Session::new(&root, "work/one", gwt_agent::AgentId::ClaudeCode);
        session.agent_member_id = Some("sage".into());
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert_eq!(
            speaker_of(&root, Some(&session.id)),
            AppHolder::Member {
                member_id: "sage".into()
            }
        );
        for unknown in [None, Some("../../x"), Some("gone")] {
            assert_eq!(speaker_of(&root, unknown), AppHolder::Gwtd);
        }
    }
}
