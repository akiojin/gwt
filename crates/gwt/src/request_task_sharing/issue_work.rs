//! What each machine of one person is doing on which Issue, and handing that
//! work over.
//!
//! An Issue is one shared item. Which machine may work on it is decided by the
//! claim on GitHub, as it always was; the item only follows. So a machine
//! writes an item it does not hold in one case only: it has the claim.

use std::{collections::BTreeSet, path::Path};

use gwt_core::{
    sharing::{
        item::{Answer, Standing},
        Actor, Copies, MachineId, Record, Role,
    },
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};

use super::{
    configured_remote, load, lock,
    record::{self, Act, Entry},
    save, SharingError, State,
};
use crate::scheduler::{AutonomousPhase, IssueClosureState, MonitorInboxState, SchedulerState};

const ITEM_PREFIX: &str = "issue-work:";
const KEEP_FINISHED_SECONDS: i64 = 14 * 24 * 60 * 60;
const MAX_DOING_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkState {
    Starting,
    Working,
    /// The agent said that it waits for something.
    Waiting,
    Reviewing,
    Delivering,
    /// A person has to decide or do something on that machine.
    NeedsPerson,
    /// Not running, and it goes on there when its turn comes.
    Queued,
    Stopped,
    Failed,
    Finished,
}

/// What another machine may see of the work on an Issue. No path, no words of
/// a conversation and no error text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedWork {
    pub title: String,
    pub state: WorkState,
    /// The tool that works on it. Agents have no name of their own.
    pub tool: Option<String>,
    /// The line the agent itself gave as what it is doing.
    pub doing: Option<String>,
    pub branch: Option<String>,
    pub pull_request: Option<u64>,
}

/// The work of this machine on one Issue as its scheduler knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalWork {
    issue: u64,
    title: Option<String>,
    state: WorkState,
    branch: Option<String>,
    pull_request: Option<u64>,
    /// The claim that lets this machine work on the Issue now.
    claim_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkView {
    pub issue: u64,
    pub machine: MachineId,
    /// Empty for this machine until it published once.
    pub machine_name: String,
    pub this_machine: bool,
    pub changed_at: UtcTimestamp,
    pub work: SharedWork,
    pub hand_over: Option<HandOver>,
    /// Work on the same Issue that the holder had not seen when it began.
    pub not_taken_in: Vec<OtherWork>,
}

/// Where a hand-over stands. The holder changes only at `Released`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandOver {
    pub to: MachineId,
    pub step: HandOverStep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HandOverStep {
    Offered,
    /// Answered here; the holder has not acted on it yet.
    Accepted,
    Declined,
    /// `to` may start the Issue. It takes the claim before it does.
    Released,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OtherWork {
    pub machine: MachineId,
    pub machine_name: String,
    pub changed_at: UtcTimestamp,
    pub work: SharedWork,
}

fn item_id(issue: u64) -> String {
    format!("{ITEM_PREFIX}{issue}")
}

fn issue_of(item: &str) -> Option<u64> {
    item.strip_prefix(ITEM_PREFIX)?.parse().ok()
}

pub(super) fn is_work(item: &str) -> bool {
    issue_of(item).is_some()
}

fn body(record: &Record) -> Option<SharedWork> {
    serde_json::from_value(record.body.clone()).ok()
}

fn is_finished(record: &Record) -> bool {
    body(record).is_some_and(|work| work.state == WorkState::Finished)
}

/// Read what this machine works on now, and how the work it still answers for
/// went on. An Issue the scheduler does not know at this moment is left out,
/// so its last state stays.
pub(super) fn observe(monitor: &SchedulerState, known: &[Record]) -> Vec<LocalWork> {
    let closed: BTreeSet<u64> = monitor
        .closure_facts()
        .filter(|record| record.state == IssueClosureState::Closed)
        .map(|record| record.issue_number)
        .collect();
    let branches: std::collections::BTreeMap<u64, String> =
        monitor.active_launched_branches().into_iter().collect();
    monitor
        .active_issue_numbers()
        .into_iter()
        .chain(known.iter().filter_map(|record| issue_of(&record.item)))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|issue| {
            let claim_id = monitor.live_claim_id(issue);
            let item = monitor.inbox_item(issue);
            let record = monitor.autonomous_record(issue);
            let state = if claim_id.is_some() {
                running_state(monitor, issue)
            } else if closed.contains(&issue) {
                WorkState::Finished
            } else if monitor.stop_only_reason(issue).is_some() {
                WorkState::Stopped
            } else {
                resting_state(item?.state)
            };
            Some(LocalWork {
                issue,
                title: item.map(|item| item.issue.title.clone()),
                state,
                branch: branches.get(&issue).cloned(),
                pull_request: record.and_then(|record| record.pr_number),
                claim_id,
            })
        })
        .collect()
}

/// The work of this machine by the claim that covers it, for the claim's own
/// comment. Only plain facts: the title is on the Issue already.
pub(super) fn by_claim(
    monitor: &SchedulerState,
) -> std::collections::BTreeMap<String, gwt_github::issue_auto_claim::ClaimWork> {
    observe(monitor, &[])
        .into_iter()
        .filter_map(|work| {
            let state = serde_json::to_value(work.state).ok()?;
            Some((
                work.claim_id?,
                gwt_github::issue_auto_claim::ClaimWork {
                    state: state.as_str()?.to_string(),
                    tool: None,
                    branch: work.branch,
                    pull_request: work.pull_request,
                },
            ))
        })
        .collect()
}

/// The tool that works on `branch`.
pub(super) fn tool_on(project_root: &Path, branch: &str) -> Option<String> {
    agent_on(project_root, branch).map(|(tool, _)| tool)
}

fn running_state(monitor: &SchedulerState, issue: u64) -> WorkState {
    let phase = monitor
        .autonomous_record(issue)
        .map_or(AutonomousPhase::Idle, |record| record.phase);
    if monitor.launched_window_id(issue).is_none() {
        WorkState::Starting
    } else if phase == AutonomousPhase::NeedsHuman
        || monitor.open_autonomous_handoff(issue).is_some()
    {
        WorkState::NeedsPerson
    } else if monitor
        .autonomous_wait(issue)
        .is_some_and(|wait| wait.invalidated.is_none())
    {
        WorkState::Waiting
    } else {
        match phase {
            AutonomousPhase::Reviewing => WorkState::Reviewing,
            AutonomousPhase::Delivering => WorkState::Delivering,
            _ => WorkState::Working,
        }
    }
}

fn resting_state(state: MonitorInboxState) -> WorkState {
    match state {
        MonitorInboxState::Launching => WorkState::Starting,
        MonitorInboxState::Launched => WorkState::Working,
        MonitorInboxState::Merged
        | MonitorInboxState::Released
        | MonitorInboxState::AwaitingMeasurement
        | MonitorInboxState::AwaitingVerification => WorkState::Finished,
        MonitorInboxState::LaunchFailed | MonitorInboxState::AgentFailed => WorkState::Failed,
        MonitorInboxState::NeedsHuman => WorkState::NeedsPerson,
        MonitorInboxState::Skipped => WorkState::Stopped,
        MonitorInboxState::Queued
        | MonitorInboxState::NotReady
        | MonitorInboxState::SourceExcluded
        | MonitorInboxState::BlockedByClaim
        | MonitorInboxState::BlockedByDependency
        | MonitorInboxState::BundledWith => WorkState::Queued,
    }
}

/// The tool that works on `branch` and the agent's own line on what it does.
fn agent_on(project_root: &Path, branch: &str) -> Option<(String, Option<String>)> {
    let projection = gwt_core::workspace_projection::load_workspace_projection(project_root)
        .inspect_err(|error| tracing::warn!(%error, "shared work: the agents cannot be read"))
        .ok()??;
    let agent = projection
        .agents
        .into_iter()
        .filter(|agent| agent.branch.as_deref() == Some(branch) && !agent.is_shell_work())
        .max_by_key(|agent| agent.updated_at)?;
    let doing = agent
        .current_focus
        .or(agent.title_summary)
        .and_then(|text| {
            let line = text.lines().find(|line| !line.trim().is_empty())?.trim();
            Some(
                gwt_core::feedback::mask_shared_text(line, project_root)
                    .chars()
                    .take(MAX_DOING_CHARS)
                    .collect(),
            )
        });
    Some((agent.agent_id, doing))
}

fn actor(me: &MachineId, role: Role) -> Actor {
    Actor {
        person: String::new(),
        machine: me.clone(),
        role,
        name: String::new(),
    }
}

/// Everything known of the work on Issues, from this machine and the others.
fn copies(state: &State, me: &MachineId) -> Copies {
    let mut copies = Copies::default();
    let others = state.others.iter().flat_map(|document| {
        document
            .records
            .iter()
            .map(move |record| (&document.machine, record))
    });
    for (sender, record) in others.chain(state.work.iter().map(|record| (me, record))) {
        if is_work(&record.item) {
            if let Err(error) = copies.merge(sender, record.clone()) {
                tracing::warn!(%error, item = record.item, "shared work: a record is refused");
            }
        }
    }
    copies
}

/// Keep what this machine still has to say.
fn keep(state: &mut State, copies: &Copies, me: &MachineId, now: UtcTimestamp) {
    state.work = copies
        .still_said_by(me)
        .filter(|record| {
            !is_finished(record) || now.whole_seconds_since(record.at) < KEEP_FINISHED_SECONDS
        })
        .cloned()
        .collect();
    state.answers.retain(|answer| {
        copies.current(&answer.item).is_some_and(|record| {
            record.version.term == answer.term
                && matches!(&record.standing, Standing::Offered { to, since }
                    if to == me && *since == answer.since)
        })
    });
}

/// Act on the answers of the others and write what changed here.
pub(super) fn keep_up(
    project_root: &Path,
    state: &mut State,
    me: &MachineId,
    local: &[LocalWork],
    now: UtcTimestamp,
) {
    let mut copies = copies(state, me);
    for work in local {
        write_local(project_root, &mut copies, me, work, now);
    }
    // After the local work: an Issue that runs here again is no longer offered.
    for document in &state.others {
        for answer in document
            .answers
            .iter()
            .filter(|answer| is_work(&answer.item))
        {
            // An answer to an offer that is closed says nothing any more.
            let _ = copies.answered(answer, actor(me, Role::Pm), now);
        }
    }
    keep(state, &copies, me, now);
}

fn write_local(
    project_root: &Path,
    copies: &mut Copies,
    me: &MachineId,
    work: &LocalWork,
    now: UtcTimestamp,
) {
    let item = item_id(work.issue);
    let known = copies.current(&item);
    let mine = known.is_some_and(|record| {
        record.holder == *me && !matches!(record.standing, Standing::Released { .. })
    });
    if !mine && work.claim_id.is_none() {
        return;
    }
    let before = known.and_then(body);
    let branch = work
        .branch
        .clone()
        .or_else(|| before.as_ref().and_then(|before| before.branch.clone()));
    let seen = work
        .claim_id
        .as_ref()
        .and(branch.as_deref())
        .and_then(|branch| agent_on(project_root, branch));
    let (tool, doing) = match seen {
        Some((tool, doing)) => (Some(tool), doing),
        // What the last agent here did stays readable after it stopped.
        None if mine => before.as_ref().map_or((None, None), |before| {
            (before.tool.clone(), before.doing.clone())
        }),
        None => (None, None),
    };
    let next = SharedWork {
        title: work
            .title
            .clone()
            .or_else(|| before.as_ref().map(|before| before.title.clone()))
            .unwrap_or_default(),
        state: work.state,
        tool,
        doing,
        branch,
        pull_request: work
            .pull_request
            .or_else(|| before.as_ref().and_then(|before| before.pull_request)),
    };
    let unchanged = before.as_ref() == Some(&next);
    let value = serde_json::json!(next);
    let by = || actor(me, Role::Agent);
    let written = match (&work.claim_id, known.is_some()) {
        (Some(claim), true) if !mine => copies.granted(&item, claim, value, by(), now),
        (_, false) => copies.create(&item, value, by(), now),
        (claim, true) => {
            let offered =
                known.is_some_and(|record| matches!(record.standing, Standing::Offered { .. }));
            if claim.is_some() && offered {
                if let Err(error) = copies.withdraw(&item, by(), now) {
                    tracing::warn!(%error, item, "shared work: the offer stays");
                }
            }
            if unchanged {
                return;
            }
            copies.write(&item, value, by(), now)
        }
    };
    if let Err(error) = written {
        tracing::warn!(%error, item, "shared work: the state was not written");
    }
}

/// Everything the machines say about their work, for reading only.
pub(super) fn view(state: &State, me: &MachineId) -> Vec<WorkView> {
    let copies = copies(state, me);
    let name = |machine: &MachineId| {
        state
            .others
            .iter()
            .chain(&state.published)
            .find(|document| document.machine == *machine)
            .map(|document| document.machine_name.clone())
            .unwrap_or_default()
    };
    let mut views: Vec<WorkView> = copies
        .items()
        .filter_map(|item| {
            let record = copies.current(item)?;
            Some(WorkView {
                issue: issue_of(item)?,
                machine: record.holder.clone(),
                machine_name: name(&record.holder),
                this_machine: record.holder == *me,
                changed_at: record.at,
                work: body(record)?,
                hand_over: hand_over_of(state, record),
                not_taken_in: copies
                    .stranded(item)
                    .into_iter()
                    // Work that was finished there leaves nothing to take in.
                    .filter(|other| !is_finished(other))
                    .filter_map(|other| {
                        Some(OtherWork {
                            machine: other.holder.clone(),
                            machine_name: name(&other.holder),
                            changed_at: other.at,
                            work: body(other)?,
                        })
                    })
                    .collect(),
            })
        })
        .collect();
    views.sort_by_key(|view| view.issue);
    views
}

fn hand_over_of(state: &State, record: &Record) -> Option<HandOver> {
    let (to, step) = match &record.standing {
        Standing::Held => return None,
        Standing::Released { to } => (to, HandOverStep::Released),
        Standing::Offered { to, .. } => {
            let answer = state
                .answers
                .iter()
                .find(|answer| answer.item == record.item);
            let step = match answer.map(|answer| answer.accept) {
                None => HandOverStep::Offered,
                Some(true) => HandOverStep::Accepted,
                Some(false) => HandOverStep::Declined,
            };
            (to, step)
        }
    };
    Some(HandOver {
        to: to.clone(),
        step,
    })
}

/// What a person or the PM can do with shared work.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkAction {
    /// Offer stopped work to another machine.
    HandOver {
        to: MachineId,
    },
    /// Take the offer back before it is answered.
    Withdraw {},
    /// Answer an offer made to this machine.
    Accept {},
    Decline {},
    /// Say that the work of the others on this Issue is taken in here.
    TakeIn {},
}

/// Change the shared state of the work on one Issue. It starts and stops
/// nothing, and it touches neither the branch nor the claim.
pub fn act(
    project_root: &Path,
    issue: u64,
    action: &WorkAction,
) -> Result<super::View, SharingError> {
    let remote = configured_remote().ok_or(SharingError::Off)?;
    let me = gwt_core::sharing::git_mailbox::machine_id(&super::root())?;
    if let WorkAction::HandOver { .. } = action {
        refuse_running(project_root, issue)?;
    }
    let guard = lock(project_root)?;
    let mut state = load(project_root, &remote)?;
    let mut copies = copies(&state, &me);
    let now = UtcTimestamp::now();
    let item = item_id(issue);
    let by = actor(&me, Role::Person);
    let invalid =
        |error: gwt_core::sharing::item::Refusal| SharingError::Invalid(error.to_string());
    match action {
        WorkAction::HandOver { to } => {
            if !state.others.iter().any(|document| document.machine == *to) {
                return Err(SharingError::Invalid(
                    "no such machine shares this project; read the shared work".into(),
                ));
            }
            let branch = copies
                .current(&item)
                .and_then(body)
                .and_then(|work| work.branch);
            if let Some(branch) = branch {
                refuse_unsent(project_root, &branch)?;
            }
            copies.offer(&item, to.clone(), by, now).map_err(invalid)?;
        }
        WorkAction::Withdraw {} => {
            copies.withdraw(&item, by, now).map_err(invalid)?;
        }
        WorkAction::Accept {} | WorkAction::Decline {} => {
            let accept = matches!(action, WorkAction::Accept {});
            let answer: Answer = copies.answer(&item, &me, accept).map_err(invalid)?;
            state.answers.retain(|known| known.item != item);
            state.answers.push(answer);
        }
        WorkAction::TakeIn {} => {
            let body = copies
                .current(&item)
                .map(|record| record.body.clone())
                .unwrap_or_default();
            copies.settle(&item, body, by, now).map_err(invalid)?;
        }
    }
    keep(&mut state, &copies, &me, now);
    save(project_root, &state)?;
    drop(guard);
    let (act, with) = match action {
        WorkAction::HandOver { to } => (Act::Offered, name_of(&state, to)),
        WorkAction::Withdraw {} => (Act::Withdrawn, None),
        WorkAction::Accept {} => (Act::TakenUp, None),
        WorkAction::Decline {} => (Act::Declined, None),
        WorkAction::TakeIn {} => (Act::TakenIn, None),
    };
    record::add(
        project_root,
        &Entry {
            own_computers: true,
            issue: Some(issue),
            with,
            ..Entry::here(act, record::Role::Pm)
        },
    );
    super::view(project_root)
}

fn name_of(state: &State, machine: &MachineId) -> Option<String> {
    state
        .others
        .iter()
        .find(|document| document.machine == *machine)
        .map(|document| document.machine_name.clone())
}

/// The claim must be gone before the work is offered, or two machines would
/// hold it at once. Stopping an agent ends its claim.
pub(super) fn refuse_running(project_root: &Path, issue: u64) -> Result<(), SharingError> {
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))?;
    let monitor = SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
    if monitor.live_claim_id(issue).is_some() || monitor.active_issue_numbers().contains(&issue) {
        return Err(SharingError::Invalid(
            "an agent works on this Issue here; stop it with issue.monitor.stop first".into(),
        ));
    }
    Ok(())
}

/// The other machine continues from the branch on `origin`. What is only here
/// would be missing there, so it has to be committed and pushed first.
pub(super) fn refuse_unsent(project_root: &Path, branch: &str) -> Result<(), SharingError> {
    let unknown = |error: gwt_core::GwtError| {
        SharingError::Invalid(format!("the state of {branch} is not known: {error}"))
    };
    let manager = gwt_git::WorktreeManager::new(project_root);
    for worktree in manager.list().map_err(unknown)? {
        if worktree.branch.as_deref() != Some(branch) {
            continue;
        }
        let changed = gwt_git::diff::get_status(&worktree.path)
            .map_err(unknown)?
            .into_iter()
            .any(|entry| {
                let path = entry.path.to_string_lossy();
                !gwt_git::worktree::status_entry_is_gwt_runtime_write(&path)
                    && !crate::managed_assets::managed_hook_config_is_disposable(
                        &worktree.path,
                        &path,
                    )
            });
        if changed {
            return Err(SharingError::Invalid(format!(
                "{branch} has changes that are not committed; commit and push them first"
            )));
        }
    }
    let reference = format!("refs/heads/{branch}");
    let head = gwt_core::process::run_git_logged(
        &["rev-parse", "--verify", "--quiet", &reference],
        Some(project_root),
    )?;
    if !head.status.success() {
        // Nothing of this branch exists here.
        return Ok(());
    }
    let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
    if manager.origin_branch_tip(branch).map_err(unknown)? != Some(head) {
        return Err(SharingError::Invalid(format!(
            "{branch} is not on origin as it is here; push it first"
        )));
    }
    Ok(())
}

/// Offers and records of work reach a document only through these.
pub(super) fn say(state: &State, document: &mut gwt_core::sharing::Document) {
    document.records.extend(state.work.iter().cloned());
    document.answers = state.answers.clone();
}

#[cfg(test)]
#[path = "issue_work_tests.rs"]
mod tests;
