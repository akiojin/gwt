//! Settings > System > My computers: the address through which the machines of
//! one person share, and what each of them says there.

use std::path::Path;

use gwt_core::{pm_request_tasks::TaskStatus, sharing::git_mailbox, timestamp::UtcTimestamp};
use serde::{Deserialize, Serialize};

use super::{
    configured_remote, confirm_private, is_private_on_github,
    issue_work::{WorkState, WorkView},
    own_repository, root, sync_now, view, GitMailbox, MachineView, State, TaskView,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    /// What this machine knows. The address is not asked.
    Status,
    /// Exchange now.
    Sync,
    /// Use this address, once it has answered.
    Connect {
        address: String,
    },
    /// Use the person's own private repository on GitHub. This press is the
    /// person's word to create it where there is none.
    ConnectMine,
    TurnOff,
}

impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Sync => "sync",
            Self::Connect { .. } => "connect",
            Self::ConnectMine => "connect_mine",
            Self::TurnOff => "turn_off",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Computer {
    pub name: String,
    pub changed_at: UtcTimestamp,
    /// Its gwt has to be updated before the PMs can talk with each other.
    pub older_gwt: bool,
    /// What goes on first, what ended last.
    pub requests: Vec<SharedRequest>,
    pub work: Vec<Work>,
}

/// One request of another computer, as much as it sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedRequest {
    pub title: String,
    pub goal: String,
    pub status: TaskStatus,
    /// What it waits for, or else what comes next.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// A change asked from here has no answer yet.
    pub change_waiting: bool,
}

impl From<&TaskView> for SharedRequest {
    fn from(view: &TaskView) -> Self {
        let task = &view.task;
        let ended = matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled);
        Self {
            title: task.draft.title.clone(),
            goal: task.draft.purpose.clone(),
            status: task.status,
            next: task
                .wait_reason
                .clone()
                .or_else(|| task.next_action.clone())
                .filter(|_| !ended),
            change_waiting: view.change_waiting,
        }
    }
}

/// The work of another computer on one Issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Work {
    pub issue: u64,
    pub title: String,
    pub state: WorkState,
    /// The line the agent itself gave as what it is doing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doing: Option<String>,
}

impl From<&WorkView> for Work {
    fn from(view: &WorkView) -> Self {
        Self {
            issue: view.issue,
            title: view.work.title.clone(),
            state: view.work.state,
            doing: view.work.doing.clone(),
        }
    }
}

/// How far down the list a request stands.
fn place(status: TaskStatus) -> u8 {
    match status {
        TaskStatus::InProgress => 0,
        TaskStatus::Waiting => 1,
        TaskStatus::Pending => 2,
        TaskStatus::Completed => 3,
        TaskStatus::Cancelled => 4,
    }
}

fn computer(machine: &MachineView, work: &[WorkView], older: bool) -> Computer {
    let mut requests: Vec<SharedRequest> = machine.tasks.iter().map(SharedRequest::from).collect();
    requests.sort_by_key(|request| place(request.status));
    Computer {
        name: machine.name.clone(),
        changed_at: machine.changed_at,
        older_gwt: older,
        requests,
        work: work
            .iter()
            .filter(|work| work.machine == machine.machine)
            .map(Work::from)
            .collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unreadable {
    pub machine: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Reply {
    /// Absent while sharing is off.
    pub address: Option<String>,
    pub this_computer: String,
    pub computers: Vec<Computer>,
    pub unreadable: Vec<Unreadable>,
    /// Changes asked of other machines without a result yet.
    pub waiting: usize,
    pub last_success: Option<UtcTimestamp>,
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Do what the screen asked and say how things stand. It talks to the remote,
/// so callers run it off the event loop.
pub fn answer(root: &Path, request: &Request) -> Reply {
    answer_with(root, request, is_private_on_github)
}

fn answer_with(
    project_root: &Path,
    request: &Request,
    is_private: impl Fn(&str) -> Result<bool, String> + Copy,
) -> Reply {
    let done = match request {
        Request::Status => Ok(()),
        // Why an exchange failed is part of the state.
        Request::Sync => {
            let _ = sync_now(project_root);
            Ok(())
        }
        Request::Connect { address } => connect(project_root, address.trim(), is_private),
        Request::ConnectMine => connect_mine(project_root, &own_repository::api, |address| {
            connect(project_root, address, is_private)
        }),
        Request::TurnOff => write_remote(""),
    };
    let mut reply = describe(project_root);
    if let Err(error) = done {
        reply.error = Some(error);
    }
    reply
}

fn connect(
    project_root: &Path,
    address: &str,
    is_private: impl FnOnce(&str) -> Result<bool, String>,
) -> Result<(), String> {
    check_address(project_root, address)?;
    let mut state = State {
        remote: address.into(),
        ..State::default()
    };
    confirm_private(&mut state, UtcTimestamp::now(), is_private).map_err(plain)?;
    let me = git_mailbox::machine_id(&root()).map_err(|error| error.to_string())?;
    GitMailbox::new(root(), address, me)
        .reach()
        .map_err(|error| format!("The address did not answer, so nothing was changed: {error}"))?;
    write_remote(address)?;
    let _ = sync_now(project_root);
    Ok(())
}

fn connect_mine(
    project_root: &Path,
    api: own_repository::Api,
    connect: impl Fn(&str) -> Result<(), String>,
) -> Result<(), String> {
    // A screen that was open before still shows the button.
    if configured_remote().is_some() {
        return Err("This computer is already connected, so nothing was changed. Turn it off first to use another repository.".into());
    }
    let repository = own_repository::find_or_create(api)?;
    let origin = gwt_core::repo_hash::repository_local_origin(project_root);
    let [first, second] = own_repository::addresses(&repository, origin.as_deref());
    connect(&first).or_else(|reason| {
        connect(&second).map_err(|_| format!("{repository} is there on GitHub. {reason}"))
    })
}

fn check_address(project_root: &Path, address: &str) -> Result<(), String> {
    if address.is_empty() || address.starts_with('-') || address.contains(char::is_control) {
        return Err("Enter the address of a git repository.".into());
    }
    if signs_in(address) {
        return Err(
            "The address holds a password or a token. Leave it out: git signs in the way it does everywhere on this computer."
                .into(),
        );
    }
    let same = |a: &str, b: &str| {
        gwt_core::repo_hash::normalize_origin_url(a) == gwt_core::repo_hash::normalize_origin_url(b)
    };
    if gwt_core::repo_hash::repository_local_origin(project_root)
        .is_some_and(|origin| same(&origin, address))
    {
        return Err(
            "This is the repository of the open project, which others may read. Use one that only you can read."
                .into(),
        );
    }
    Ok(())
}

/// The part before `@` of an address with a scheme.
fn user_part(address: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = address.split_once("://")?;
    let (user, _) = rest.split('/').next()?.rsplit_once('@')?;
    Some((scheme, user))
}

/// A user name alone is how ssh addresses are written; over HTTP it can be a
/// token.
fn signs_in(address: &str) -> bool {
    user_part(address)
        .is_some_and(|(scheme, user)| user.contains(':') || !scheme.eq_ignore_ascii_case("ssh"))
}

/// The settings file can hold what this screen refuses. It is not shown.
fn without_sign_in(text: &str, address: &str) -> String {
    match user_part(address) {
        Some((_, user)) if signs_in(address) && !user.is_empty() => {
            text.replace(&format!("{user}@"), "")
        }
        _ => text.into(),
    }
}

fn plain(error: super::SharingError) -> String {
    match error {
        super::SharingError::NotPrivate(reason) => format!("Nothing was changed: {reason}"),
        error => error.to_string(),
    }
}

fn write_remote(remote: &str) -> Result<(), String> {
    let path = gwt_config::Settings::global_config_path().ok_or("The home folder is unknown.")?;
    crate::system_settings::write_task_sharing_remote(&path, remote)
        .map_err(|error| format!("The setting was not saved: {error}"))
}

fn describe(project_root: &Path) -> Reply {
    let mut reply = Reply {
        this_computer: crate::process::current_hostname(),
        ..Reply::default()
    };
    let Some(remote) = configured_remote() else {
        return reply;
    };
    let shown = |text: &str| without_sign_in(text, &remote);
    reply.address = Some(shown(&remote));
    let view = match view(project_root) {
        Ok(view) => view,
        Err(error) => {
            reply.error = Some(shown(&error.to_string()));
            return reply;
        }
    };
    let older = super::older_machines(&remote).unwrap_or_else(|error| {
        tracing::warn!(%error, "which computers need an update could not be read");
        Default::default()
    });
    reply.computers = view
        .machines
        .iter()
        .map(|machine| computer(machine, &view.work, older.contains(&machine.machine)))
        .collect();
    reply.unreadable = view
        .unreadable
        .into_iter()
        .map(|(machine, reason)| Unreadable { machine, reason })
        .collect();
    reply.waiting = view.waiting.len();
    reply.last_success = view.last_success;
    reply.last_error = view.last_error.as_deref().map(shown);
    reply
}

#[cfg(test)]
#[path = "own_machines_tests.rs"]
mod tests;
