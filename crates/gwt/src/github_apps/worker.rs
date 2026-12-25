//! The `gwtd` side of the App setup, and how the running gwt calls it.
//!
//! Only `gwtd` touches a key (FR-009). gwt starts it for one request at a
//! time, sends the request on stdin, and reads an answer that holds no key,
//! token or code.

use std::{
    io::Write as _,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{
    engine::{path_or_default, Engine, NextStep},
    github::{GitHubApps, GITHUB_API},
    keys::OsSecretStore,
    seat, RemovalStage,
};

/// `gwtd __internal github-app`.
pub const COMMAND: &str = "github-app";
const MAX_REQUEST_BYTES: usize = 256 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    Begin {
        repository: String,
        /// The project that writes with the App once it is ready.
        project_key: Option<String>,
    },
    /// Look whether another computer made the App already.
    Find {
        repository: String,
    },
    /// A key the person made for this computer. It goes no further than here.
    AddKey {
        repository: String,
        project_key: Option<String>,
        app_id: u64,
        key: String,
    },
    /// GitHub came back from the registration page.
    Complete {
        state: String,
        code: String,
    },
    Check {
        record_id: String,
        #[serde(default)]
        repository: Option<String>,
    },
    /// The person confirmed that this App is removed.
    Remove {
        record_id: String,
    },
    /// Only this computer stops using the App.
    ForgetKey {
        record_id: String,
    },
    AdvanceDue,
    Advance {
        record_id: String,
    },
    ConfirmDeleted {
        record_id: String,
    },
    KeepRegistration {
        record_id: String,
    },
    /// The project writes with the App from now on.
    UseApp {
        project_key: String,
        repository: String,
    },
    /// The project writes with the person's login again.
    UseLogin {
        project_key: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<NextStep>,
}

impl From<Result<Option<NextStep>, String>> for Answer {
    fn from(result: Result<Option<NextStep>, String>) -> Self {
        match result {
            Ok(next) => Self { error: None, next },
            Err(error) => Self {
                error: Some(error),
                next: None,
            },
        }
    }
}

pub fn run(engine: &Engine<'_>, request: Request) -> Answer {
    match request {
        Request::Begin {
            repository,
            project_key,
        } => engine.begin(&repository, project_key.as_deref()).map(Some),
        Request::Find { repository } => engine.find(&repository).map(|()| None),
        Request::AddKey {
            repository,
            project_key,
            app_id,
            key,
        } => engine
            .add_key(&repository, project_key.as_deref(), app_id, &key)
            .map(Some),
        Request::Complete { state, code } => engine.complete(&state, &code).map(Some),
        Request::Check {
            record_id,
            repository,
        } => engine
            .check(&record_id, repository.as_deref())
            .and_then(|()| engine.start_projects(&record_id))
            .map(|()| None),
        Request::Remove { record_id } => engine.remove(&record_id).map(|()| None),
        Request::ForgetKey { record_id } => engine.forget_key(&record_id).map(|()| None),
        Request::AdvanceDue => engine.advance_due().map(|()| None),
        Request::Advance { record_id } => engine.advance(&record_id).map(|()| None),
        Request::ConfirmDeleted { record_id } => engine.confirm_deleted(&record_id).map(|()| None),
        Request::KeepRegistration { record_id } => {
            engine.keep_registration(&record_id).map(|()| None)
        }
        Request::UseApp {
            project_key,
            repository,
        } => engine.use_app(&project_key, &repository).map(|()| None),
        Request::UseLogin { project_key } => engine.use_login(&project_key).map(|()| None),
    }
    .into()
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Answer one request read from stdin. An agent's own session is refused: the
/// setup and the removal belong to the person (FR-040).
pub fn answer(input: &str) -> Answer {
    let refuse = |reason: &str| Answer::from(Err(reason.to_string()));
    if gwt_core::env::var_os(gwt_agent::GWT_SESSION_ID_ENV).is_some() {
        return refuse("An agent cannot set up or remove a GitHub App.");
    }
    if input.len() > MAX_REQUEST_BYTES {
        return refuse("The request is too large.");
    }
    // The parser's error could quote the request, which can hold a code or a key.
    let Ok(request) = serde_json::from_str(input) else {
        return refuse("The request could not be read.");
    };
    let github = match GitHubApps::new(GITHUB_API) {
        Ok(github) => github,
        Err(error) => return refuse(&error),
    };
    run(
        &Engine {
            ledger_path: path_or_default(None),
            keys: &OsSecretStore::APPS,
            github,
            usable: seat::usable_here,
            login: || gwt_github::client::http::gh_auth_token().ok(),
            now: unix_now(),
        },
        request,
    )
}

/// `gwtd __internal …`: run the command when it is one of this module's.
pub fn dispatch<E: crate::cli::CliEnv>(env: &mut E, args: &[String]) -> Option<i32> {
    let (command, rest) = args.split_first()?;
    Some(match command.as_str() {
        COMMAND => {
            let sent = env.read_stdin().ok().and_then(|input| {
                let answer = serde_json::to_string(&answer(&input)).ok()?;
                writeln!(env.stdout(), "{answer}").ok()
            });
            i32::from(sent.is_none())
        }
        // These two write to the caller's own streams.
        seat::GH_COMMAND => seat::run_gh(rest, env.repo_path()),
        seat::CREDENTIAL_COMMAND => {
            let verb = rest.first().map_or("", String::as_str);
            seat::answer_git(verb, env.repo_path())
        }
        _ => return None,
    })
}

/// Run `request` in `gwtd`. Blocks until GitHub answered or timed out.
pub fn call(request: &Request) -> Answer {
    match call_child(request) {
        Ok(answer) => answer,
        Err(error) => Answer {
            error: Some(error),
            next: None,
        },
    }
}

/// The `gwtd` that belongs to this gwt.
pub(super) fn gwtd() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|path| crate::cli::gwtd_resolver::gwtd_companion_path(&path))
        .filter(|path| path.is_file())
        .or_else(crate::cli::gwtd_resolver::resolve_gwtd_path)
}

fn call_child(request: &Request) -> Result<Answer, String> {
    const FAILED: &str = "gwt could not start its background program for GitHub Apps.";
    let program = gwtd().ok_or(FAILED)?;
    let body = serde_json::to_vec(request).map_err(|_| FAILED)?;
    let mut child = gwt_core::process::hidden_command(program)
        .args(["__internal", COMMAND])
        // gwt itself may have been started inside an agent's terminal.
        .env_remove(gwt_agent::GWT_SESSION_ID_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FAILED)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&body).map_err(|_| FAILED)?;
    }
    let output = child.wait_with_output().map_err(|_| FAILED)?;
    serde_json::from_slice(&output.stdout).map_err(|_| FAILED.to_string())
}

/// Go on with removals that did not finish, in the background. Without one
/// this reads one file and does nothing else.
pub fn continue_removals() {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if next_retry().is_none() || RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("gwt-github-app-removal".into())
        .spawn(|| {
            // Ends by itself once only the person's step is left.
            while let Some(wait) = next_retry() {
                std::thread::sleep(wait);
                log_failure(&call(&Request::AdvanceDue));
            }
            RUNNING.store(false, Ordering::Release);
        });
}

fn log_failure(answer: &Answer) {
    if let Some(error) = &answer.error {
        tracing::warn!(%error, "removing a GitHub App did not finish");
    }
}

/// The time until the next automatic step, or `None` when none is left.
fn next_retry() -> Option<Duration> {
    const SHORTEST: u64 = 30;
    let now = unix_now();
    super::load(&super::ledger_path())
        .ok()?
        .apps
        .iter()
        .filter_map(|record| record.removal.as_ref())
        .filter(|removal| removal.stage < RemovalStage::DeleteRegistration)
        .map(|removal| removal.retry_at.saturating_sub(now).max(SHORTEST))
        .min()
        .map(Duration::from_secs)
}
