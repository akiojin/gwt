//! The `gwtd` side of the App setup, and how the running gwt calls it.
//!
//! Only `gwtd` touches a key (FR-009). gwt starts it for one request at a
//! time, sends the request on stdin, and reads an answer that holds no key,
//! token or code.

use std::{
    collections::BTreeSet,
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
    seat, AppHolder, RemovalStage,
};

/// `gwtd __internal github-app`.
pub const COMMAND: &str = "github-app";
const MAX_REQUEST_BYTES: usize = 256 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    Begin {
        holder: AppHolder,
        label: String,
        repository: String,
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
    /// Clear away the Apps of agents that are not in `members`.
    RemoveAbsent {
        members: BTreeSet<String>,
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
    /// The project writes with one identity for each agent from now on.
    Separate {
        project_key: String,
        repository: String,
        holders: Vec<(AppHolder, String)>,
    },
    /// The project writes with the person's login again.
    Rejoin {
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
            holder,
            label,
            repository,
        } => engine.begin(&holder, &label, &repository).map(Some),
        Request::Complete { state, code } => engine.complete(&state, &code).map(Some),
        Request::Check {
            record_id,
            repository,
        } => engine
            .check(&record_id, repository.as_deref())
            .map(|()| None),
        Request::RemoveAbsent { members } => engine.remove_absent(&members).and_then(|due| {
            if due {
                engine.advance_due()?;
            }
            Ok(None)
        }),
        Request::AdvanceDue => engine.advance_due().map(|()| None),
        Request::Advance { record_id } => engine.advance(&record_id).map(|()| None),
        Request::ConfirmDeleted { record_id } => engine.confirm_deleted(&record_id).map(|()| None),
        Request::KeepRegistration { record_id } => {
            engine.keep_registration(&record_id).map(|()| None)
        }
        Request::Separate {
            project_key,
            repository,
            holders,
        } => engine
            .separate(&project_key, &repository, &holders)
            .map(|()| None),
        Request::Rejoin { project_key } => engine.rejoin(&project_key).map(|()| None),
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
    // The parser's error could quote the request, which can hold a code.
    let Ok(request) = serde_json::from_str(input) else {
        return refuse("The request could not be read.");
    };
    if let Request::Separate { repository, .. } = &request {
        if let Err(reason) = seat::usable_here(repository) {
            return refuse(&reason);
        }
    }
    let github = match GitHubApps::new(GITHUB_API) {
        Ok(github) => github,
        Err(error) => return refuse(&error),
    };
    run(
        &Engine {
            ledger_path: path_or_default(None),
            keys: &OsSecretStore::APPS,
            github,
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

/// Clear away the Apps of deleted agents. Without any App on this computer
/// this reads one missing file and does nothing else. `members` is every
/// agent of this computer; an empty list means that it is not known.
pub fn follow_members(members: BTreeSet<String>) {
    let waits = |ledger: super::AppLedger| {
        ledger.apps.iter().any(|record| match &record.removal {
            Some(removal) => removal.stage < RemovalStage::DeleteRegistration,
            None => {
                matches!(&record.holder, AppHolder::Member { member_id } if !members.contains(member_id))
            }
        })
    };
    if members.is_empty() || !super::load(&super::ledger_path()).is_ok_and(waits) {
        return;
    }
    static RUNNING: AtomicBool = AtomicBool::new(false);
    let _ = std::thread::Builder::new()
        .name("gwt-github-app-removal".into())
        .spawn(move || {
            log_failure(&call(&Request::RemoveAbsent { members }));
            if RUNNING.swap(true, Ordering::AcqRel) {
                return;
            }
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
