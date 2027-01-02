//! Request tasks shared between the machines of one person (Issue #7063,
//! owner decision 2026-11-16).
//!
//! The machine that holds a request keeps the only store that is written.
//! The others see a summary and ask for changes; the holder applies each one
//! once, through the same [`TaskStore`] a local change uses. What was said is
//! never shared: a summary carries neither the original text nor the receipts.
//!
//! The same documents say what each machine is doing on which Issue; see
//! [`issue_work`]. What the other people on the repository are doing does not
//! go through here; see [`team`].
//!
//! Off until `[task_sharing] remote` names a git remote. A GitHub repository is
//! used only after GitHub confirms that it is private.

pub mod asking;
pub mod issue_work;
mod on_github;
pub mod overlap;
pub mod own_machines;
mod own_questions;
mod own_repository;
pub mod panel;
pub mod people;
pub mod questions;
pub mod record;
pub mod team;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use gwt_core::{
    feedback::mask_shared_text,
    operation_deadline::NamedFileLock,
    pm_request_tasks::{
        self, Action, ActorKind, Request, Snapshot, Task, TaskDraft, TaskError, TaskStatus,
        TaskStore,
    },
    public_identity::marker,
    sharing::{
        document::{ChangeOutcome, Line, SCHEMA_VERSION},
        git_mailbox::{self, GitMailbox},
        item::{Answer, Basis},
        Actor, ChangeRequest, ChangeResult, Copies, Document, Link, MachineId, Purpose, Received,
        Record, Role, Version,
    },
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use record::{Act, Entry};

const ITEM_PREFIX: &str = "request-task";
const STATE_FILE: &str = "project-state/shared-request-tasks.json";
/// GitHub recommends at most six pushes a minute for one repository, which all
/// machines and projects of the person share.
const INTERVAL_SECONDS: i64 = 60;
/// One project's fetch serves the others that are due in the same interval.
const REUSE_FETCH: Duration = Duration::from_secs(45);
/// A repository can be made public later.
const PRIVATE_CHECK_SECONDS: i64 = 60 * 60;
/// How long an earlier confirmation is enough while GitHub cannot be asked.
const PRIVATE_GRACE_SECONDS: i64 = 24 * 60 * 60;
/// How every mark of [`mask_shared_text`] begins.
const HIDDEN: &str = "[REDACTED";
const MAX_FINISHED: usize = 50;
const MAX_OUTCOMES: usize = 50;
const MAX_COMPUTER_NAMES: usize = 256;
const MAX_COMPUTER_NAMES_BYTES: u64 = 64 * 1024;

/// The text as it leaves this machine. The PM shares from its own worktree and
/// the scan of Issues from the project's folder, so neither is named here: the
/// holder must know its text again whoever sent it.
fn as_sent(text: &str) -> String {
    mask_shared_text(text, Path::new(""))
}

/// What another machine may see of a request. The rest stays where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedTask {
    pub draft: TaskDraft,
    pub parent_id: Option<String>,
    pub status: TaskStatus,
    pub condition_revision: u64,
    pub review_generation: u64,
    pub review_required: bool,
    pub next_action: Option<String>,
    pub wait_reason: Option<String>,
}

impl SharedTask {
    /// `task` with its texts as they leave this machine.
    fn of(task: &Task) -> Self {
        let mut shared = Self {
            draft: task.draft.clone(),
            parent_id: task.parent_id.clone(),
            status: task.status,
            condition_revision: task.condition_revision,
            review_generation: task.review_generation,
            review_required: task.review_required,
            next_action: task.next_action.clone(),
            wait_reason: task.wait_reason.clone(),
        };
        for text in shared.texts() {
            *text = as_sent(text);
        }
        shared
    }

    fn texts(&mut self) -> impl Iterator<Item = &mut String> {
        draft_texts(&mut self.draft)
            .chain(&mut self.next_action)
            .chain(&mut self.wait_reason)
    }
}

fn draft_texts(draft: &mut TaskDraft) -> impl Iterator<Item = &mut String> {
    [&mut draft.title, &mut draft.purpose]
        .into_iter()
        .chain(&mut draft.completion_conditions)
}

/// What the person or the PM wrote in a change.
fn action_texts(action: &mut Action) -> Vec<&mut String> {
    match action {
        Action::Update { task } => draft_texts(task).collect(),
        Action::Progress {
            wait_reason,
            next_action,
            ..
        } => wait_reason.iter_mut().chain([next_action]).collect(),
        Action::Complete { evidence, .. } => evidence.iter_mut().collect(),
        _ => Vec::new(),
    }
}

/// Another machine sends back the texts it did not change as it saw them. Here
/// they stand in full, so they stay what they are. `Err` for a text that was
/// changed around a part only this machine has.
fn keep_own_texts(action: &mut Action, task: &Task) -> Result<(), ()> {
    let keep = |text: &mut String, own: &mut Vec<&String>| {
        let seen = |own: &&String| as_sent(own);
        if let Some(index) = own.iter().position(|own| seen(own) == *text) {
            *text = own.remove(index).clone();
            return Ok(());
        }
        let hidden = own.iter().any(|own| seen(own).contains(HIDDEN));
        if hidden && text.contains(HIDDEN) {
            return Err(());
        }
        Ok(())
    };
    match action {
        Action::Update { task: draft } => {
            keep(&mut draft.title, &mut vec![&task.draft.title])?;
            keep(&mut draft.purpose, &mut vec![&task.draft.purpose])?;
            let mut own: Vec<&String> = task.draft.completion_conditions.iter().collect();
            // Of several that look the same from outside, nobody can say which
            // one was taken away.
            let guess = draft.completion_conditions.iter().any(|back| {
                let same: Vec<_> = own.iter().filter(|own| as_sent(own) == *back).collect();
                let sent_back = draft.completion_conditions.iter().filter(|it| *it == back);
                same.iter().any(|own| *own != same[0]) && sent_back.count() < same.len()
            });
            if guess {
                return Err(());
            }
            for condition in &mut draft.completion_conditions {
                keep(condition, &mut own)?;
            }
        }
        Action::Progress {
            wait_reason,
            next_action,
            ..
        } => {
            keep(next_action, &mut task.next_action.iter().collect())?;
            if let Some(reason) = wait_reason {
                keep(reason, &mut task.wait_reason.iter().collect())?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A change this machine asked for and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settled {
    pub request: ChangeRequest,
    pub outcome: ChangeOutcome,
    pub at: UtcTimestamp,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct State {
    /// The remote all of this belongs to. Another remote starts afresh.
    remote: String,
    private_confirmed_at: Option<UtcTimestamp>,
    next_attempt: Option<UtcTimestamp>,
    last_success: Option<UtcTimestamp>,
    last_error: Option<String>,
    /// Sent, without a result yet. Never sent again under another id.
    waiting: Vec<ChangeRequest>,
    settled: Vec<Settled>,
    /// Results the asking machine has not confirmed by dropping its request.
    results: Vec<ChangeResult>,
    /// What this machine says, and whether it has arrived.
    published: Option<Document>,
    delivered: bool,
    others: Vec<Document>,
    /// What this machine says about its work on Issues.
    work: Vec<Record>,
    /// Offers of work this machine answered and the holder has not acted on.
    answers: Vec<Answer>,
    /// What this machine's PM said to those of the others.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lines: Vec<Line>,
    unreadable: BTreeMap<String, String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SharingError {
    #[error(
        "sharing_off: set `remote` under [task_sharing] in ~/.gwt/config.toml on every machine"
    )]
    Off,
    #[error("not_private: {0}")]
    NotPrivate(String),
    #[error("invalid_change: {0}")]
    Invalid(String),
    #[error("{0}")]
    Link(#[from] gwt_core::sharing::LinkError),
    #[error("{0}")]
    Tasks(#[from] TaskError),
    #[error("{0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineView {
    pub machine: MachineId,
    pub name: String,
    /// When this machine last said something new, not when it was last awake.
    pub changed_at: UtcTimestamp,
    pub tasks: Vec<TaskView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskView {
    pub item: String,
    pub seen: Version,
    pub changed_at: UtcTimestamp,
    pub task: SharedTask,
    /// A change of this machine is on its way to the holder.
    pub change_waiting: bool,
}

/// Everything known on this machine. Reading it never touches the network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct View {
    pub enabled: bool,
    /// This machine in the shared documents. An offer of work names it.
    pub this_machine: Option<MachineId>,
    pub machines: Vec<MachineView>,
    pub work: Vec<issue_work::WorkView>,
    pub unreadable: BTreeMap<String, String>,
    pub waiting: Vec<ChangeRequest>,
    pub settled: Vec<Settled>,
    pub last_success: Option<UtcTimestamp>,
    pub last_error: Option<String>,
}

fn root() -> PathBuf {
    gwt_core::paths::gwt_home().join("task-sharing")
}

/// The random id this computer made for itself.
pub(crate) fn this_machine() -> io::Result<MachineId> {
    git_mailbox::machine_id(&root())
}

fn names_path() -> PathBuf {
    root().join("computer-names.json")
}

/// Keep what the person's other computers are called. A claim on an Issue
/// shows a marker only, and just this file leads from it to a name.
fn note_names(others: &[Document]) -> io::Result<()> {
    let path = names_path();
    std::fs::create_dir_all(root())?;
    let _lock = NamedFileLock::acquire(&path.with_extension("lock"), "task_sharing_computer_names")?;
    let known = computer_names(&path)?;
    let mut names = known.clone();
    // Another project can have met other computers, so none is taken out.
    names.extend(others.iter().map(|document| {
        let name = &document.machine_name;
        (marker(&document.machine, name), name.clone())
    }));
    if names == known {
        return Ok(());
    }
    if names.len() > MAX_COMPUTER_NAMES {
        return Err(io::Error::other("the shared computer name store is full"));
    }
    let text = serde_json::to_string(&names).map_err(io::Error::other)?;
    if text.len() as u64 > MAX_COMPUTER_NAMES_BYTES {
        return Err(io::Error::other("the shared computer name store exceeds its byte limit"));
    }
    gwt_config::atomic::write_atomic(&path, &text).map_err(io::Error::other)
}

fn computer_names(path: &Path) -> io::Result<BTreeMap<String, String>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_COMPUTER_NAMES_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_COMPUTER_NAMES_BYTES {
        return Err(io::Error::other("the shared computer name store exceeds its byte limit"));
    }
    let names: BTreeMap<String, String> = serde_json::from_slice(&bytes).map_err(|error| {
        io::Error::new(io::ErrorKind::InvalidData, format!("read shared computer names: {error}"))
    })?;
    if names.len() > MAX_COMPUTER_NAMES {
        return Err(io::Error::other("the shared computer name store exceeds its entry limit"));
    }
    Ok(names)
}

/// What the person's other computers are called.
pub(crate) fn own_computer_names() -> io::Result<Vec<String>> {
    Ok(computer_names(&names_path())?.into_values().collect())
}

/// The name of another computer of this person, by its public marker.
pub(crate) fn own_computer_name(marker: &str) -> io::Result<Option<String>> {
    Ok(computer_names(&names_path())?
        .remove(marker)
        .filter(|name| !name.trim().is_empty()))
}

fn project_dir(project_root: &Path) -> PathBuf {
    gwt_core::pm_peer::project_dir(project_root)
}

fn project_key(project_root: &Path) -> String {
    project_dir(project_root)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn configured_remote() -> Option<String> {
    crate::worktree::current_settings()
        .task_sharing
        .remote()
        .map(str::to_string)
}

/// The other machines whose gwt cannot read what the PMs say to each other.
/// Nor can it read the rest of a machine that says such things.
fn older_machines(remote: &str) -> Result<BTreeSet<MachineId>, SharingError> {
    let me = git_mailbox::machine_id(&root())?;
    let versions = GitMailbox::new(root(), remote, me).read_versions()?;
    Ok(versions
        .into_iter()
        .filter(|(_, reads)| *reads < SCHEMA_VERSION)
        .map(|(machine, _)| machine)
        .collect())
}

fn load(project_root: &Path, remote: &str) -> Result<State, SharingError> {
    let state = match std::fs::read(project_dir(project_root).join(STATE_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
        Err(error) => return Err(error.into()),
    };
    Ok(if state.remote == remote {
        state
    } else {
        State {
            remote: remote.into(),
            ..State::default()
        }
    })
}

fn save(project_root: &Path, state: &State) -> Result<(), SharingError> {
    let path = project_dir(project_root).join(STATE_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string(state).map_err(io::Error::other)?;
    gwt_config::atomic::write_atomic(&path, &text).map_err(io::Error::other)?;
    Ok(())
}

fn lock(project_root: &Path) -> io::Result<NamedFileLock> {
    let path = project_dir(project_root).join(STATE_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    NamedFileLock::acquire(&path.with_extension("lock"), "request_task_sharing")
}

fn item_id(machine: &MachineId, task_id: &str) -> String {
    format!("{ITEM_PREFIX}:{machine}:{task_id}")
}

fn task_id<'a>(item: &'a str, machine: &MachineId) -> Option<&'a str> {
    item.strip_prefix(ITEM_PREFIX)?
        .strip_prefix(':')?
        .strip_prefix(machine.as_str())?
        .strip_prefix(':')
}

/// The store's revision orders one task's changes, so no second counter can
/// disagree with it.
fn version(state: &Snapshot, task: &Task) -> Version {
    let seq = state
        .receipts
        .iter()
        .rev()
        .find_map(|receipt| {
            let recorded = receipt
                .tasks
                .iter()
                .find(|recorded| recorded.draft.id == task.draft.id)?;
            // A read can show a reopen that the next write will record.
            Some(if recorded == task {
                receipt.revision
            } else {
                state.revision
            })
        })
        .unwrap_or(state.revision);
    Version {
        term: 1,
        seq: seq.max(1),
    }
}

fn records(state: &Snapshot, me: &MachineId) -> Result<Vec<Record>, SharingError> {
    let mut rows = Vec::new();
    for task in state.tasks.values() {
        let receipt = state.receipts.iter().rev().find(|receipt| {
            receipt
                .tasks
                .iter()
                .any(|recorded| recorded.draft.id == task.draft.id)
        });
        let Some(receipt) = receipt else { continue };
        let body = serde_json::to_value(SharedTask::of(task)).map_err(io::Error::other)?;
        let actor = Actor {
            person: String::new(),
            machine: me.clone(),
            role: match receipt.actor.kind {
                ActorKind::Pm => Role::Pm,
                ActorKind::User | ActorKind::Intake => Role::Person,
            },
            name: String::new(),
        };
        let mut record = Record::created(&item_id(me, &task.draft.id), body, actor, receipt.at);
        record.version = version(state, task);
        debug_assert_eq!(record.basis, Basis::Created);
        rows.push((is_finished(task.status), record));
    }
    // Everything open, and the finished requests that changed last.
    rows.sort_by_key(|(finished, record)| (*finished, std::cmp::Reverse(record.version.seq)));
    let open = rows.iter().filter(|(finished, _)| !finished).count();
    rows.truncate(open + MAX_FINISHED);
    let mut records: Vec<Record> = rows.into_iter().map(|(_, record)| record).collect();
    records.sort_by(|a, b| a.item.cmp(&b.item));
    Ok(records)
}

fn is_finished(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Completed | TaskStatus::Cancelled)
}

/// The changes a person can make to a tracked request, and nothing that
/// claims a source, creates a request or reassesses one for the PM.
fn changed_task(action: &Action) -> Option<&str> {
    match action {
        Action::Update { task } => Some(&task.id),
        Action::Progress { task_id, .. }
        | Action::Complete { task_id, .. }
        | Action::Reopen { task_id }
        | Action::Cancel { task_id } => Some(task_id),
        _ => None,
    }
}

/// Apply one request of another machine. `Err` means the result is not known
/// yet and the same request is tried again; it can still take effect only once.
fn apply(
    store: &TaskStore,
    me: &MachineId,
    from: &MachineId,
    request: &ChangeRequest,
) -> Result<ChangeOutcome, TaskError> {
    let refused = |reason: String| Ok(ChangeOutcome::Refused { reason });
    let Some(id) = task_id(&request.item, me) else {
        return refused("this machine does not hold the request".into());
    };
    let action: Action = match serde_json::from_value(request.change.clone()) {
        Ok(action) => action,
        Err(error) => return refused(format!("the change cannot be read: {error}")),
    };
    if changed_task(&action) != Some(id) {
        return refused("the change is not one a person can ask for on this request".into());
    }
    let operation_id = format!("shared:{from}:{}", request.id);
    let applied = |state: &Snapshot| {
        state
            .receipts
            .iter()
            .find(|receipt| receipt.operation_id == operation_id)
            .map(|receipt| ChangeOutcome::Applied {
                version: Version {
                    term: 1,
                    seq: receipt.revision,
                },
            })
    };
    loop {
        let Some(state) = store.read()? else {
            return refused("the request is no longer tracked".into());
        };
        if let Some(outcome) = applied(&state) {
            return Ok(outcome);
        }
        let Some(task) = state.tasks.get(id) else {
            return refused("the request is no longer tracked".into());
        };
        if version(&state, task) != request.seen {
            return refused("the request changed after it was read; look at it again".into());
        }
        let mut action = action.clone();
        if keep_own_texts(&mut action, task).is_err() {
            return refused("part of the changed text is only on this machine; change it here, or write the whole text anew".into());
        }
        let result = store.apply(
            &pm_request_tasks::Actor {
                kind: ActorKind::User,
                id: format!("machine:{from}"),
            },
            &Request {
                operation_id: operation_id.clone(),
                expected_revision: state.revision,
                reason: "Changed from another machine".into(),
                action,
            },
        );
        match result {
            Ok(receipt) => {
                return Ok(ChangeOutcome::Applied {
                    version: Version {
                        term: 1,
                        seq: receipt.revision,
                    },
                })
            }
            // Something else on this machine was written in between. Look
            // again: it may have been this request or another one.
            Err(TaskError::Conflict { .. }) => {}
            Err(error @ (TaskError::Unreadable(_) | TaskError::PersistenceUnconfirmed(_))) => {
                return Err(error)
            }
            Err(error) => return refused(error.to_string()),
        }
    }
}

fn is_private_on_github(repository: &str) -> Result<bool, String> {
    let endpoint = format!("repos/{repository}");
    let output = gwt_core::process_console::spawn_logged_blocking(
        &gwt_core::process_console::global(),
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        &[
            "api",
            endpoint.as_str(),
            "--hostname",
            "github.com",
            "--jq",
            ".visibility",
        ],
        gwt_core::process_console::SpawnOptions::new("gh api repository visibility"),
    )
    .map_err(|error| error.to_string())?;
    if !output.success() {
        return Err(output.stderr.trim().to_string());
    }
    Ok(output.stdout.trim() == "private")
}

/// Refuse a GitHub repository that others can read, or that cannot be asked
/// about. Any other remote is the person's own statement.
fn confirm_private(
    state: &mut State,
    now: UtcTimestamp,
    is_private: impl FnOnce(&str) -> Result<bool, String>,
) -> Result<(), SharingError> {
    let age = state
        .private_confirmed_at
        .map(|at| now.whole_seconds_since(at));
    if age.is_some_and(|age| (0..PRIVATE_CHECK_SECONDS).contains(&age)) {
        return Ok(());
    }
    let answer = match on_github::repository(&state.remote) {
        Ok(None) => return Ok(()),
        Ok(Some(repository)) => is_private(&repository),
        Err(reason) => Err(reason),
    };
    match answer {
        Ok(true) => {
            state.private_confirmed_at = Some(now);
            Ok(())
        }
        Ok(false) => {
            state.private_confirmed_at = None;
            Err(SharingError::NotPrivate(
                "the shared repository is not private, so nothing is sent to it".into(),
            ))
        }
        Err(_) if age.is_some_and(|age| (0..PRIVATE_GRACE_SECONDS).contains(&age)) => Ok(()),
        Err(reason) => Err(SharingError::NotPrivate(format!(
            "GitHub did not confirm that the shared repository is private: {reason}"
        ))),
    }
}

/// Take in what the others said, act on it and say what is new here.
fn exchange(
    project_root: &Path,
    state: &mut State,
    link: &impl Link,
    me: &MachineId,
    machine_name: &str,
    work: &[issue_work::LocalWork],
    now: UtcTimestamp,
) -> Result<(), SharingError> {
    let project = project_key(project_root);
    let store = TaskStore::for_repo(project_root);
    let collected = link.collect(&project)?;
    state.unreadable = collected
        .unreadable
        .into_iter()
        .map(|(machine, reason)| (machine.to_string(), reason))
        .collect();
    state.others.clear();
    let mut failure = None;
    let mut asked_here = Vec::new();
    for received in collected.documents {
        if let Err(reason) = received.check(Purpose::OwnMachines, &project) {
            state
                .unreadable
                .insert(received.from.to_string(), reason.to_string());
            continue;
        }
        let Received { from, document } = received;
        take_results(state, me, &document, now);
        // The asker saw the result once its request is gone.
        state.results.retain(|result| {
            result.to != from
                || document
                    .requests
                    .iter()
                    .any(|request| request.id == result.request_id)
        });
        for request in document.requests.iter().filter(|request| request.to == *me) {
            if state
                .results
                .iter()
                .any(|result| result.to == from && result.request_id == request.id)
            {
                continue;
            }
            match apply(&store, me, &from, request) {
                Ok(outcome) => {
                    let act = match outcome {
                        ChangeOutcome::Applied { .. } => Act::ChangeMade,
                        ChangeOutcome::Refused { .. } => Act::ChangeRefused,
                    };
                    asked_here.push((act, document.machine_name.clone()));
                    state.results.push(ChangeResult {
                        request_id: request.id.clone(),
                        to: from.clone(),
                        outcome,
                        at: now,
                    });
                }
                Err(error) => failure = Some(error),
            }
        }
        state.others.push(document);
    }
    issue_work::keep_up(project_root, state, me, work, now);

    let mut document = Document::new(
        Purpose::OwnMachines,
        &project,
        me.clone(),
        machine_name,
        now,
    );
    document.records = match store.read()? {
        Some(snapshot) => records(&snapshot, me)?,
        None => Vec::new(),
    };
    issue_work::say(state, &mut document);
    document.requests = state.waiting.clone();
    document.results = state.results.clone();
    own_questions::tell(
        state,
        me,
        questions::is_stopped(project_root),
        &mut document,
    );
    if let Some(published) = &state.published {
        if document.says_the_same_as(published) {
            document = published.clone();
        }
    }
    if !state.delivered || state.published.as_ref() != Some(&document) {
        state.published = Some(document.clone());
        state.delivered = false;
        // What was applied and what is being said is on disk before it is sent.
        save(project_root, state)?;
        // A result is on disk now, so the change is not made again.
        for (act, computer) in asked_here.drain(..) {
            record::add(
                project_root,
                &Entry {
                    own_computers: true,
                    with: Some(computer),
                    ..Entry::here(act, record::Role::Person)
                },
            );
        }
        link.publish(&document)?;
        state.delivered = true;
    }
    failure.map_or(Ok(()), |error| Err(error.into()))
}

fn take_results(state: &mut State, me: &MachineId, document: &Document, now: UtcTimestamp) {
    for result in document.results.iter().filter(|result| result.to == *me) {
        let Some(index) = state
            .waiting
            .iter()
            .position(|request| request.id == result.request_id && request.to == document.machine)
        else {
            continue;
        };
        let request = state.waiting.remove(index);
        state.settled.push(Settled {
            request,
            outcome: result.outcome.clone(),
            at: now,
        });
    }
    let excess = state.settled.len().saturating_sub(MAX_OUTCOMES);
    state.settled.drain(..excess);
}

fn run(
    project_root: &Path,
    remote: &str,
    work: &[issue_work::LocalWork],
    now: UtcTimestamp,
    reuse_fetch: Duration,
    is_private: impl FnOnce(&str) -> Result<bool, String>,
) -> Result<(), SharingError> {
    let _lock = lock(project_root)?;
    let mut state = load(project_root, remote)?;
    let result = (|| {
        confirm_private(&mut state, now, is_private)?;
        let me = git_mailbox::machine_id(&root())?;
        let link = GitMailbox::new(root(), remote, me.clone()).reuse_fetch(reuse_fetch);
        let name = crate::process::current_hostname();
        exchange(project_root, &mut state, &link, &me, &name, work, now)
    })();
    match &result {
        Ok(()) => {
            state.last_success = Some(now);
            state.last_error = None;
            if let Err(error) = note_names(&state.others) {
                tracing::warn!(%error, "the names of the other computers were not kept");
            }
        }
        Err(error) => state.last_error = Some(error.to_string()),
    }
    state.next_attempt = now.checked_add(time::Duration::seconds(INTERVAL_SECONDS));
    save(project_root, &state)?;
    result
}

/// Exchange now, whatever the interval says. The work on Issues is said as the
/// last scan of the scheduler saw it.
pub fn sync_now(project_root: &Path) -> Result<View, SharingError> {
    let remote = configured_remote().ok_or(SharingError::Off)?;
    run(
        project_root,
        &remote,
        &[],
        UtcTimestamp::now(),
        Duration::ZERO,
        is_private_on_github,
    )?;
    view(project_root)
}

/// Called by the Issues scan on every pass. Without a remote it reads the
/// settings and nothing else. The exchange runs on a thread of its own.
pub fn maybe_spawn(
    project_root: &Path,
    config: &gwt_config::TaskSharingConfig,
    monitor: &crate::SchedulerState,
) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    let Some(remote) = config.remote().map(str::to_string) else {
        return;
    };
    let now = UtcTimestamp::now();
    let known = load(project_root, &remote);
    if known
        .as_ref()
        .is_ok_and(|state| state.next_attempt.is_some_and(|at| now < at))
        || RUNNING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let work = issue_work::observe(
        monitor,
        &known.map_or_else(|_| Vec::new(), |state| state.work),
    );
    let project_root = project_root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("request-task-sharing".into())
        .spawn(move || {
            if let Err(error) = run(
                &project_root,
                &remote,
                &work,
                now,
                REUSE_FETCH,
                is_private_on_github,
            ) {
                tracing::warn!(%error, "request tasks were not shared");
            }
            RUNNING.store(false, Ordering::Release);
        });
    if let Err(error) = spawned {
        RUNNING.store(false, Ordering::Release);
        tracing::warn!(%error, "request task sharing: failed to start its thread");
    }
}

/// What this machine knows of the others.
pub fn view(project_root: &Path) -> Result<View, SharingError> {
    let Some(remote) = configured_remote() else {
        return Ok(View::default());
    };
    let state = load(project_root, &remote)?;
    let me = git_mailbox::machine_id(&root())?;
    let work = issue_work::view(&state, &me);
    let mut unreadable = state.unreadable;
    let mut machines = Vec::new();
    for document in state.others {
        let mut copies = Copies::default();
        for record in document.records {
            if issue_work::is_work(&record.item) {
                continue;
            }
            if let Err(error) = copies.merge(&document.machine, record) {
                unreadable.insert(document.machine.to_string(), error.to_string());
            }
        }
        let items: Vec<String> = copies.items().map(str::to_string).collect();
        let mut tasks = Vec::new();
        for item in items {
            let Some(record) = copies.current(&item) else {
                continue;
            };
            match serde_json::from_value(record.body.clone()) {
                Ok(task) if task_id(&item, &document.machine).is_some() => tasks.push(TaskView {
                    change_waiting: state.waiting.iter().any(|request| request.item == item),
                    seen: record.version,
                    changed_at: record.at,
                    task,
                    item,
                }),
                _ => {
                    unreadable.insert(
                        document.machine.to_string(),
                        "a request cannot be read; update gwt on both machines".into(),
                    );
                }
            }
        }
        machines.push(MachineView {
            machine: document.machine,
            name: document.machine_name,
            changed_at: document.at,
            tasks,
        });
    }
    machines.sort_by(|a, b| (&a.name, &a.machine).cmp(&(&b.name, &b.machine)));
    Ok(View {
        enabled: true,
        this_machine: Some(me),
        machines,
        work,
        unreadable,
        waiting: state.waiting,
        settled: state.settled,
        last_success: state.last_success,
        last_error: state.last_error,
    })
}

/// Ask the machine that holds a request to change it. The change takes effect
/// there, once, if the request is still as it was `seen`.
pub fn request_change(
    project_root: &Path,
    item: &str,
    seen: Version,
    action: &Action,
) -> Result<ChangeRequest, SharingError> {
    let remote = configured_remote().ok_or(SharingError::Off)?;
    let _lock = lock(project_root)?;
    let mut state = load(project_root, &remote)?;
    let invalid = |reason: &str| SharingError::Invalid(reason.into());
    let (holder, computer) = state
        .others
        .iter()
        .find(|document| {
            !issue_work::is_work(item) && document.records.iter().any(|record| record.item == item)
        })
        .map(|document| (document.machine.clone(), document.machine_name.clone()))
        .ok_or_else(|| invalid("no other machine shares this request; read the shared list"))?;
    if changed_task(action) != task_id(item, &holder) {
        return Err(invalid(
            "use update, progress, complete, reopen or cancel on the same request",
        ));
    }
    if state.waiting.iter().any(|request| request.item == item) {
        return Err(invalid(
            "an earlier change to this request is still on its way; wait for its result",
        ));
    }
    // What this machine only passes back is already as it left the holder.
    let mut seen_texts: Option<SharedTask> = state
        .others
        .iter()
        .flat_map(|document| &document.records)
        .find(|record| record.item == item)
        .and_then(|record| serde_json::from_value(record.body.clone()).ok());
    let seen_texts: Vec<String> = seen_texts
        .iter_mut()
        .flat_map(SharedTask::texts)
        .map(|text| text.clone())
        .collect();
    let mut action = action.clone();
    for text in action_texts(&mut action) {
        if !seen_texts.contains(text) {
            *text = as_sent(text);
        }
    }
    let request = ChangeRequest {
        id: uuid::Uuid::new_v4().to_string(),
        to: holder,
        item: item.into(),
        seen,
        change: json!(action),
        actor: Actor {
            person: String::new(),
            machine: git_mailbox::machine_id(&root())?,
            role: Role::Person,
            name: String::new(),
        },
        at: UtcTimestamp::now(),
    };
    state.waiting.push(request.clone());
    save(project_root, &state)?;
    record::add(
        project_root,
        &Entry {
            own_computers: true,
            with: Some(computer),
            ..Entry::here(Act::ChangeAsked, record::Role::Pm)
        },
    );
    Ok(request)
}

#[cfg(test)]
#[path = "request_task_sharing_tests.rs"]
mod tests;
