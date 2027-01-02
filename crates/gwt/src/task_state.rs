//! How a task stands, decided in one place (work-item-model-unification
//! FR-013 to FR-018).
//!
//! The Tasks screen, a task's own screen, the navigation, the phone and
//! `scheduler.status` all show what [`TaskStanding::of`] says. Each of them used
//! to work it out from the states of the queue
//! ([`MonitorInboxState`]), and they did not agree. Those stay as the detail of
//! a row. Nothing here is asked, stored or started.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
};

use gwt_core::stuck_reason::{StuckKind, StuckReason};
use serde::{Deserialize, Serialize};

use crate::{
    scheduler::{
        MonitorInboxState, SchedulerAgentStatus, SchedulerInboxItem, SchedulerInboxSummary,
        SchedulerIssueState, STOP_ONLY_REASON_PREFIX,
    },
    SchedulerStatusView, WindowProcessStatus,
};

/// The words for a task, the ones the Tasks screen has
/// (issue-window-sole-work-surface FR-061).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// It waits for the person.
    NeedsYou,
    /// The agent could not be started or did not get through.
    Error,
    Running,
    /// It cannot move on yet, and what it waits for is known.
    Stuck,
    /// It starts by itself when its turn comes.
    Queued,
    /// It is open, and nothing starts it.
    NotQueued,
    Finished,
}

/// What the word alone does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPause {
    /// Stuck: somebody stopped it, or nothing goes on with it any more.
    Stopped,
    /// Stuck: its agent waits for something that gwt goes on with by itself.
    Waits,
    /// Running: its agent has nothing to do at the moment.
    Idle,
}

/// Who makes the next move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NextMove {
    Person,
    /// The Project Manager.
    Pm,
    Agent,
    /// gwt goes on by itself.
    Gwt,
    /// Another task, another gwt or somebody outside the project.
    Others,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStanding<'a> {
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<TaskPause>,
    /// What it waits for, where that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StuckKind>,
    /// Always there for `needs_you`, `error` and `stuck`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Cow<'a, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<NextMove>,
    /// The reason is in the words of an agent, which no screen translates.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_agent: bool,
}

/// What the queue knows of the task.
#[derive(Debug, Clone, Copy)]
pub struct TaskRow<'a> {
    pub state: MonitorInboxState,
    pub closed: bool,
    pub message: Option<&'a str>,
    pub stuck: Option<&'a StuckReason>,
    /// The checks after the merge that only the person makes.
    pub own_checks: usize,
}

impl<'a> From<&'a SchedulerInboxItem> for TaskRow<'a> {
    fn from(item: &'a SchedulerInboxItem) -> Self {
        Self {
            state: item.state,
            closed: item.issue.state == SchedulerIssueState::Closed,
            message: item.error_message.as_deref(),
            stuck: item.stuck.as_ref(),
            own_checks: item.own_checks,
        }
    }
}

impl<'a> From<&'a SchedulerInboxSummary> for TaskRow<'a> {
    fn from(row: &'a SchedulerInboxSummary) -> Self {
        Self {
            state: row.state,
            closed: row.github_state == SchedulerIssueState::Closed,
            message: row.error_message.as_deref(),
            stuck: row.stuck.as_ref(),
            own_checks: row.own_checks,
        }
    }
}

impl<'a> TaskRow<'a> {
    /// The person or the Project Manager stopped it: it did not fail, and asks
    /// for nothing. The queue writes such a reason with these words in front.
    pub fn stopped_on_purpose(&self) -> bool {
        matches!(
            self.state,
            MonitorInboxState::NeedsHuman
                | MonitorInboxState::LaunchFailed
                | MonitorInboxState::AgentFailed
        ) && self
            .message
            .is_some_and(|message| message.starts_with(STOP_ONLY_REASON_PREFIX))
    }

    /// It failed, or gwt gave it up.
    pub fn held(&self) -> bool {
        matches!(
            self.state,
            MonitorInboxState::NeedsHuman
                | MonitorInboxState::LaunchFailed
                | MonitorInboxState::AgentFailed
        ) && !self.stopped_on_purpose()
    }

    /// Its change is in.
    pub fn landed(&self) -> bool {
        matches!(
            self.state,
            MonitorInboxState::Merged | MonitorInboxState::Released
        )
    }

    fn words(&self) -> Option<&'a str> {
        let stuck = self.stuck.map(|stuck| stuck.reason.as_str());
        [self.message, stuck]
            .into_iter()
            .flatten()
            .map(|text| text.strip_prefix(STOP_ONLY_REASON_PREFIX).unwrap_or(text))
            .map(str::trim)
            .find(|text| !text.is_empty())
    }
}

/// One agent of the task, whether it reviews or implements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskAgent<'a> {
    pub status: WindowProcessStatus,
    /// It has a process. The window of one without is a record.
    #[serde(default)]
    pub live: bool,
    /// It waits, and for the person (decision-queue FR-019).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asks: bool,
    /// It works, or something happened to it in the last three days.
    #[serde(default)]
    pub recent: bool,
    /// What its window says of a wait or an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Cow<'a, str>>,
}

/// More of a detail than this is the output of a tool, not a reason.
const DETAIL_CHARS: usize = 300;

impl<'a> TaskAgent<'a> {
    pub fn new(
        status: WindowProcessStatus,
        live: bool,
        recent: bool,
        detail: Option<&'a str>,
    ) -> Self {
        let tells = matches!(
            status,
            WindowProcessStatus::Waiting | WindowProcessStatus::Error
        );
        let asked = (live && status == WindowProcessStatus::Waiting)
            .then(|| crate::pm_hold::asked_of_the_person(detail))
            .flatten();
        let asks = asked.is_some();
        // Mask tool failures before shortening them, even when gwt retries on its own.
        let detail = match asked {
            Some(words) => words,
            None => detail.filter(|_| tells).map(|text| crate::pm_hold::shown(text.trim())),
        };
        let detail = detail
            .filter(|detail| !detail.trim().is_empty())
            .map(
                |detail| match detail.trim().char_indices().nth(DETAIL_CHARS) {
                    Some((end, _)) => Cow::Owned(format!("{}\u{2026}", &detail.trim()[..end])),
                    None if detail.trim().len() < detail.len() => {
                        Cow::Owned(detail.trim().to_owned())
                    }
                    None => Cow::Owned(detail),
                },
            );
        Self {
            status,
            live,
            asks,
            recent,
            detail,
        }
    }

    pub fn into_owned(self) -> TaskAgent<'static> {
        TaskAgent {
            status: self.status,
            live: self.live,
            asks: self.asks,
            recent: self.recent,
            detail: self.detail.map(|detail| Cow::Owned(detail.into_owned())),
        }
    }

    /// The one that says most, whatever the order in which they were seen.
    fn first(agents: &[Self], is: impl Fn(&Self) -> bool) -> Option<&Self> {
        (agents.iter().filter(|agent| is(agent)))
            .min_by_key(|agent| (agent.detail.is_none(), agent.detail.as_deref()))
    }

    fn works(&self) -> bool {
        self.live
            && matches!(
                self.status,
                WindowProcessStatus::Running | WindowProcessStatus::Starting
            )
    }
}

/// Everything a task's standing follows from.
#[derive(Debug, Clone, Copy, Default)]
pub struct TaskFacts<'a> {
    pub row: Option<TaskRow<'a>>,
    pub closed: bool,
    /// It has a place in the queue of this computer.
    pub in_line: bool,
    pub agents: &'a [TaskAgent<'a>],
    /// A question about it is registered for the person.
    pub decision: bool,
    /// What an agent of it last said that it cannot go on without (a `blocked`
    /// post that nobody answered), while the agent is there or the post is new.
    pub blocked: Option<&'a StuckReason>,
    /// It was stopped or failed in the last three days.
    pub ended_lately: bool,
    /// gwt starts tasks by itself here.
    pub starts_tasks: bool,
}

impl TaskFacts<'_> {
    /// Something happened to it in the last three days.
    pub fn recent(&self) -> bool {
        self.ended_lately || self.blocked.is_some() || self.agents.iter().any(|agent| agent.recent)
    }

    /// A failure is new, or gwt or its Project Manager goes on with it
    /// (project-per-browser-tab FR-051).
    pub fn goes_on(&self) -> bool {
        self.recent() || self.starts_tasks && self.row.is_some_and(|row| row.held())
    }
}

/// How long something that ended is shown without being asked for
/// (project-per-browser-tab FR-052). `web/recent.js` has the same time for what
/// is no task.
pub const RECENT_MS: u64 = 3 * 24 * 60 * 60 * 1000;

pub fn is_recent(at_ms: Option<u64>, now_ms: u64) -> bool {
    at_ms.is_some_and(|at| at.saturating_add(RECENT_MS) > now_ms)
}

/// When the agent of a Session worked last, as its record says.
pub fn worked_last(sessions_dir: &std::path::Path, session_id: &str) -> Option<u64> {
    let session =
        gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml"))).ok()?;
    let last = [
        Some(session.last_activity_at),
        session.last_hook_event_at,
        session.last_completed_stop_at,
    ];
    let last = last.into_iter().flatten().max()?;
    u64::try_from(last.timestamp_millis()).ok()
}

/// Adds the agents whose windows are only a record: they ended before this gwt
/// started, so that nobody sees them at work any more. The screens have them.
pub fn with_ended_agents(
    status: &mut SchedulerAgentStatus,
    windows: Vec<crate::PersistedWindowState>,
    sessions_dir: &std::path::Path,
    now_ms: u64,
) {
    let Some(task_agents) = &mut status.task_agents else {
        return;
    };
    for window in windows {
        let Some(number) = window
            .linked_issue_number
            .filter(|_| window.preset.is_agent_terminal())
        else {
            continue;
        };
        let row = (status.inbox.iter()).find(|row| row.issue_number == number);
        // How one ended counts for nothing else, and each costs a read.
        let counts = window.status == WindowProcessStatus::Error
            || row.is_some_and(|row| TaskRow::from(row).held());
        let agents = task_agents.get(&number);
        let live = agents.is_some_and(|agents| agents.iter().any(|agent| agent.live));
        if row.is_none() || !counts || live {
            continue;
        }
        let last = window
            .session_id
            .and_then(|session| worked_last(sessions_dir, &session));
        let recent = is_recent(last, now_ms);
        let ended = TaskAgent::new(window.status, false, recent, None);
        task_agents.entry(number).or_default().push(ended);
    }
}

/// When each task of a project was stopped or failed last.
fn ended_at(status: &SchedulerStatusView) -> HashMap<u64, u64> {
    let stops = (status.task_stops.iter()).map(|stop| (stop.issue_number, stop.at.as_deref()));
    let failures = (status.autonomous_issues.iter()).map(|issue| {
        let last = issue.tries.last();
        (issue.issue_number, last.map(|one| one.failed_at.as_str()))
    });
    let mut ends = HashMap::new();
    for (issue, at) in stops.chain(failures) {
        let at = at
            .and_then(gwt_core::timestamp::UtcTimestamp::parse_rfc3339)
            .and_then(|at| u64::try_from(at.timestamp_millis()).ok());
        if let Some(at) = at {
            let last = ends.entry(issue).or_insert(at);
            *last = at.max(*last);
        }
    }
    ends
}

/// A `blocked` post that nobody answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedPost {
    pub stuck: StuckReason,
    pub at_ms: u64,
}

/// What is written about the tasks of a project beside its queue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskNotes {
    /// The tasks a decision waits about.
    pub decisions: BTreeSet<u64>,
    /// What an agent said that it cannot go on without, while nobody answered.
    pub blocked: BTreeMap<u64, BlockedPost>,
    /// The ones among them, and among those that were asked about, whose Issue
    /// is closed: the queue does not have such a task any more.
    pub closed: BTreeSet<u64>,
}

/// What the queue of a project says of all its tasks.
#[derive(Debug, Clone, Default)]
pub struct QueueFacts {
    line: HashSet<u64>,
    ends: HashMap<u64, u64>,
    pub starts_tasks: bool,
}

impl From<&SchedulerStatusView> for QueueFacts {
    fn from(status: &SchedulerStatusView) -> Self {
        Self {
            line: (status.terminal_queue.iter())
                .map(|entry| entry.number)
                .collect(),
            ends: ended_at(status),
            starts_tasks: status.enabled,
        }
    }
}

impl QueueFacts {
    pub fn of<'a>(
        &self,
        number: u64,
        row: Option<TaskRow<'a>>,
        agents: &'a [TaskAgent<'a>],
        notes: Option<&'a TaskNotes>,
        now_ms: u64,
    ) -> TaskFacts<'a> {
        let ended = row.is_some_and(|row| row.held() || row.stopped_on_purpose());
        let blocked = notes
            .and_then(|notes| notes.blocked.get(&number))
            .filter(|post| {
                is_recent(Some(post.at_ms), now_ms) || agents.iter().any(|agent| agent.live)
            });
        TaskFacts {
            row,
            closed: row.is_some_and(|row| row.closed)
                || notes.is_some_and(|notes| notes.closed.contains(&number)),
            in_line: self.line.contains(&number),
            agents,
            decision: notes.is_some_and(|notes| notes.decisions.contains(&number)),
            blocked: blocked.map(|post| &post.stuck),
            ended_lately: ended && is_recent(self.ends.get(&number).copied(), now_ms),
            starts_tasks: self.starts_tasks,
        }
    }
}

/// The tasks of `scheduler.status`, each as every screen shows it. None at all
/// while nobody can say what the agents do: a task at work would read as one
/// that nobody works on.
pub fn of_status<'a>(
    status: &'a SchedulerAgentStatus,
    notes: &'a TaskNotes,
    now_ms: u64,
) -> Vec<(u64, TaskStanding<'a>)> {
    let Some(task_agents) = &status.task_agents else {
        return Vec::new();
    };
    let queue = match &status.gui_status {
        Some(view) => QueueFacts::from(view),
        None => QueueFacts {
            line: status.queue.iter().copied().collect(),
            ends: HashMap::new(),
            starts_tasks: status.enabled,
        },
    };
    (status.inbox.iter())
        .map(|row| {
            let number = row.issue_number;
            let agents = task_agents.get(&number);
            let facts = queue.of(
                number,
                Some(row.into()),
                agents.map_or(&[], Vec::as_slice),
                Some(notes),
                now_ms,
            );
            (number, TaskStanding::of(&facts))
        })
        .collect()
}

const NO_DETAILS: &str = "The agent reported an error without any details.";
const NOT_STARTED: &str = "The agent could not be started. gwt recorded no reason.";
const ASKED: &str = "A question about it waits for your answer.";
const ASKS: &str = "Its agent waits for your answer.";
const WAITS: &str = "Its agent waits, and gwt goes on with it by itself.";
const NO_REASON: &str = "gwt recorded no reason.";

impl<'a> TaskStanding<'a> {
    fn new(state: TaskState, next: Option<NextMove>) -> Self {
        Self {
            state,
            pause: None,
            kind: None,
            reason: None,
            next,
            by_agent: false,
        }
    }

    fn because(self, reason: Option<&'a str>, fallback: &'static str) -> Self {
        Self {
            reason: Some(Cow::Borrowed(reason.unwrap_or(fallback))),
            ..self
        }
    }

    fn pausing(self, pause: TaskPause) -> Self {
        Self {
            pause: Some(pause),
            ..self
        }
    }

    fn stuck(stuck: Option<&'a StuckReason>, words: Option<&'a str>) -> Self {
        let kind = stuck.and_then(|stuck| stuck.kind);
        let next = match kind {
            Some(StuckKind::Dependency) => NextMove::Gwt,
            Some(StuckKind::Conflict | StuckKind::External) => NextMove::Others,
            _ => NextMove::Pm,
        };
        let own = stuck
            .map(|stuck| stuck.reason.trim())
            .filter(|text| !text.is_empty());
        Self {
            kind,
            ..Self::new(TaskState::Stuck, Some(next)).because(own.or(words), NO_REASON)
        }
    }

    /// What an agent said on the Board that it cannot go on without.
    fn told(blocked: &'a StuckReason) -> Self {
        Self {
            by_agent: !blocked.reason.trim().is_empty(),
            ..Self::stuck(Some(blocked), None)
        }
    }

    /// The one decision. The order of the branches is the order of what counts:
    /// a question for the person, the agents at work, then the queue.
    pub fn of(facts: &TaskFacts<'a>) -> Self {
        let agents = facts.agents;
        let has_live = agents.iter().any(|agent| agent.live);
        let works = agents.iter().any(TaskAgent::works);
        let landed = facts.row.is_some_and(|row| row.landed());
        let closed = facts.closed;

        if let Some(asking) = TaskAgent::first(agents, |agent| agent.asks) {
            return Self::new(TaskState::NeedsYou, Some(NextMove::Person))
                .because(asking.detail.as_deref(), ASKS);
        }
        if facts.decision && (has_live || !landed && !closed) {
            return Self::new(TaskState::NeedsYou, Some(NextMove::Person)).because(None, ASKED);
        }
        // The window of an agent stays open after the merge, and holds no work.
        // How that agent ended says nothing about the task.
        let rest = || {
            (agents.iter().filter(|agent| agent.live)).all(|agent| {
                matches!(
                    agent.status,
                    WindowProcessStatus::Idle | WindowProcessStatus::Error
                )
            })
        };
        if landed && rest() || closed && !has_live {
            return Self::new(TaskState::Finished, None);
        }
        // An earlier error only describes this task once no agent is live.
        let failed = TaskAgent::first(agents, |agent| {
            agent.status == WindowProcessStatus::Error && (agent.live || !has_live)
        });
        if works {
            return Self::new(TaskState::Running, Some(NextMove::Agent));
        }
        if closed && rest() {
            return Self::new(TaskState::Running, Some(NextMove::Agent)).pausing(TaskPause::Idle);
        }
        if has_live {
            return Self::beside_a_live_agent(facts, failed);
        }
        let row = facts.row;
        // It has started, so its place in the queue says nothing.
        let started = row.is_some_and(|row| {
            matches!(
                row.state,
                MonitorInboxState::Launching | MonitorInboxState::Launched
            )
        });
        if let Some(held) = row.and_then(|row| Self::held_by_the_queue(facts, row)) {
            return held;
        }
        let failed = failed.filter(|_| facts.goes_on());
        let failed = || {
            failed.map(|agent| {
                Self::new(TaskState::Error, Some(NextMove::Pm))
                    .because(agent.detail.as_deref(), NO_DETAILS)
            })
        };
        if let Some(failed) = started.then(failed).flatten() {
            return failed;
        }
        // Its turn comes, whatever an agent said or how one ended before.
        if facts.in_line {
            return Self::new(TaskState::Queued, Some(NextMove::Gwt));
        }
        if let Some(blocked) = facts.blocked {
            return Self::told(blocked);
        }
        failed().unwrap_or_else(|| Self::new(TaskState::NotQueued, Some(NextMove::Pm)))
    }

    /// An agent is there, and none of them works.
    fn beside_a_live_agent(facts: &TaskFacts<'a>, failed: Option<&'a TaskAgent<'a>>) -> Self {
        if let Some(row) = facts.row.filter(|row| row.own_checks > 0) {
            return Self::for_the_person(row);
        }
        if let Some(agent) = failed {
            return Self::failure(facts, agent.detail.as_deref(), NO_DETAILS);
        }
        let waiting =
            |agent: &TaskAgent| agent.live && agent.status == WindowProcessStatus::Waiting;
        if let Some(agent) = TaskAgent::first(facts.agents, waiting) {
            return Self::new(TaskState::Stuck, Some(NextMove::Gwt))
                .pausing(TaskPause::Waits)
                .because(agent.detail.as_deref(), WAITS);
        }
        // It has nothing to do because of what it said it cannot go on without.
        if let Some(blocked) = facts.blocked {
            return Self::told(blocked);
        }
        // gwt gave it up. The Project Manager looks at it first, and the
        // person only once a question is there (decision-queue FR-019).
        let given_up = facts
            .row
            .filter(|row| row.state == MonitorInboxState::NeedsHuman && !row.stopped_on_purpose());
        match given_up {
            Some(row) => Self::given_up(facts, row),
            None => Self::new(TaskState::Running, Some(NextMove::Agent)).pausing(TaskPause::Idle),
        }
    }

    /// The states in which the queue holds a task that nobody works on.
    fn held_by_the_queue(facts: &TaskFacts<'a>, row: TaskRow<'a>) -> Option<Self> {
        use MonitorInboxState as Row;
        if row.stopped_on_purpose() {
            return Some(Self {
                next: Some(NextMove::Person),
                ..Self::stuck(row.stuck, row.words()).pausing(TaskPause::Stopped)
            });
        }
        if row.own_checks > 0 {
            return Some(Self::for_the_person(row));
        }
        match row.state {
            Row::NeedsHuman => Some(Self::given_up(facts, row)),
            Row::LaunchFailed => Some(Self::failure(facts, row.words(), NOT_STARTED)),
            Row::AgentFailed => Some(Self::failure(facts, row.words(), NO_DETAILS)),
            Row::AwaitingMeasurement | Row::AwaitingVerification | Row::BlockedByClaim => {
                Some(Self::stuck(row.stuck, row.words()))
            }
            Row::BlockedByDependency if !facts.in_line => Some(Self::stuck(row.stuck, row.words())),
            _ => None,
        }
    }

    /// The change is in, and only the person can check the rest.
    fn for_the_person(row: TaskRow<'a>) -> Self {
        Self {
            state: TaskState::NeedsYou,
            next: Some(NextMove::Person),
            ..Self::stuck(row.stuck, row.words())
        }
    }

    /// A failure asks for a look while something goes on with it. After that it
    /// only stands still, like one that somebody stopped.
    fn failure(facts: &TaskFacts<'a>, words: Option<&'a str>, fallback: &'static str) -> Self {
        if facts.goes_on() {
            Self::new(TaskState::Error, Some(NextMove::Pm)).because(words, fallback)
        } else {
            Self::new(TaskState::Stuck, Some(NextMove::Person))
                .pausing(TaskPause::Stopped)
                .because(words, fallback)
        }
    }

    fn given_up(facts: &TaskFacts<'a>, row: TaskRow<'a>) -> Self {
        let stuck = Self::stuck(row.stuck, row.words());
        if facts.goes_on() {
            stuck
        } else {
            Self {
                next: Some(NextMove::Person),
                ..stuck.pausing(TaskPause::Stopped)
            }
        }
    }

    pub fn into_owned(self) -> TaskStanding<'static> {
        TaskStanding {
            reason: self.reason.map(|reason| Cow::Owned(reason.into_owned())),
            state: self.state,
            pause: self.pause,
            kind: self.kind,
            next: self.next,
            by_agent: self.by_agent,
        }
    }
}

#[cfg(test)]
mod tests;
