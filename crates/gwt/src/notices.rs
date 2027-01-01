//! The notices of every project, kept by gwt itself
//! (notification-toast-center FR-033 to FR-036).
//!
//! A project's page keeps its own history, so nobody hears of what happened
//! while that page was closed. This list is fed from the events gwt sends to
//! the pages of a project, whether a page is open or not, and every page gets
//! it on its Hub connection: whole once, then only what changed.
//!
//! A row is one cause on one issue, agent or machine; what repeats adds to its
//! count. The records of a project are never read for it.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, LazyLock, Mutex, PoisonError},
    time::Duration,
};

use gwt_core::{repo_hash::ProjectKey, timestamp::UtcTimestamp};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    project_notifications::NotificationCategory,
    project_transport::DispatchTarget,
    protocol::BackendEvent,
    scheduler::{MonitorInboxState, MonitorNotificationTransition},
    WindowProcessStatus,
};

/// Rows kept for each project, and for the machine.
const MAX_ROWS: usize = 100;
/// Times kept for one row.
const MAX_TIMES: usize = 10;
/// Events waiting for the next refresh. A full queue drops its oldest.
const MAX_WAITING: usize = 2_048;
/// The shortest time between two writes of the file.
const SAVE_INTERVAL: Duration = Duration::from_secs(1);
const FILE_VERSION: u32 = 1;

/// One row, as the pages get it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub id: String,
    /// The project it belongs to; `None` for this machine.
    pub project_key: Option<String>,
    pub category: NotificationCategory,
    pub level: String,
    /// What the message is about. Without one the message leads.
    pub title: Option<String>,
    pub message: String,
    /// The original text of a failure. It can hold the output of other
    /// programs, so it is never written to the file.
    pub details: Option<String>,
    pub had_details: bool,
    pub issue_number: Option<u64>,
    pub window_id: Option<String>,
    /// Set on the row of a state that lasts, so a page can lead to it.
    #[serde(default)]
    pub state: Option<NoticeState>,
    pub latest_at: UtcTimestamp,
    /// The latest times it happened, oldest first.
    pub times: Vec<UtcTimestamp>,
    pub count: u64,
    pub unread: bool,
    /// What it asked for is over.
    pub resolved: bool,
}

impl Notice {
    fn new(
        id: String,
        project_key: Option<String>,
        category: NotificationCategory,
        level: &str,
        message: String,
        now: UtcTimestamp,
    ) -> Self {
        Self {
            id,
            project_key,
            category,
            level: level.to_owned(),
            title: None,
            message,
            details: None,
            had_details: false,
            issue_number: None,
            window_id: None,
            state: None,
            latest_at: now,
            times: Vec::new(),
            count: 0,
            unread: true,
            resolved: false,
        }
    }

    fn set_details(&mut self, details: Option<&str>) {
        self.details = details.map(str::to_owned);
        self.had_details = details.is_some();
    }
}

/// What stands in the way of a project's Issues as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeState {
    /// Issues could not do its own work, a scan for one.
    IssuesFailure,
    /// Work is ready, and no agent can take it.
    NoAgent,
}

/// A person's change to some rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeAction {
    Read,
    Dismiss,
}

/// One event a page of a project (or every page) got, before it is a notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeSignal {
    Issues {
        /// `None` for a notice of gwt itself.
        project_key: Option<String>,
        level: String,
        transition: Option<MonitorNotificationTransition>,
        message: String,
        issue_number: Option<u64>,
    },
    /// What stands in the way of a project's Issues as a whole, if anything.
    Standing {
        project_key: String,
        last_error: Option<String>,
        blackout: Option<String>,
    },
    /// The merged tasks of a project that wait for the person's own checks.
    /// `None` when the project has no task at all, or none was read yet.
    Checks {
        project_key: String,
        tasks: Option<Vec<(u64, String)>>,
        /// The tasks that were handed back to the person.
        asking: Vec<u64>,
        /// The tasks that are neither done nor taken away.
        open: Vec<u64>,
        /// Whether a waiting one could not start because every terminal of
        /// this computer is in use. Not known while one is being started.
        no_terminal: Option<bool>,
    },
    Window {
        project_key: String,
        window_id: String,
        status: WindowProcessStatus,
        /// Set when the event itself says how the process ended. A window's
        /// saved state alone never reports a failure (FR-020).
        ended: Option<WindowEnd>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowEnd {
    pub detail: Option<String>,
    pub retryable: bool,
}

impl NoticeSignal {
    /// What `event` tells a project or every page. How something ended that a
    /// page of a project asked for belongs to the project as well;
    /// `project_of_page` finds it. The rest of a reply is that page's own.
    /// Something a person should know about a project, without an issue.
    pub fn project_info(project_key: String, message: String) -> Self {
        Self::Issues {
            project_key: Some(project_key),
            level: "info".into(),
            transition: None,
            message,
            issue_number: None,
        }
    }

    pub(crate) fn of(
        target: &DispatchTarget,
        event: &BackendEvent,
        project_of_page: impl FnOnce(&str) -> Option<ProjectKey>,
    ) -> Option<Self> {
        let project_key = match target {
            DispatchTarget::Project(key) => Some(key.to_string()),
            DispatchTarget::All => None,
            DispatchTarget::Client(id) if matches!(event, BackendEvent::SchedulerToast { .. }) => {
                Some(project_of_page(id)?.to_string())
            }
            _ => return None,
        };
        match event {
            BackendEvent::SchedulerToast { message, .. }
                if ANSWERS_ON_SCREEN.contains(&message.as_str()) =>
            {
                None
            }
            BackendEvent::SchedulerToast {
                level,
                message,
                issue_number,
                notification_transition,
                host_notice,
                ..
            } if *host_notice || project_key.is_some() => Some(Self::Issues {
                project_key: project_key.filter(|_| !host_notice),
                level: level.clone(),
                transition: *notification_transition,
                message: message.clone(),
                issue_number: *issue_number,
            }),
            BackendEvent::SchedulerStatus { status } => Some(Self::Standing {
                project_key: project_key?,
                last_error: status.last_error.clone(),
                blackout: status.agent_blackout.clone(),
            }),
            BackendEvent::SchedulerInbox { items } => Some(Self::Checks {
                project_key: project_key?,
                no_terminal: {
                    // A task that gwt gave up on keeps its old reason, so only
                    // one that is tried again says what is so now.
                    let short = items.iter().any(|item| {
                        item.state == MonitorInboxState::Queued
                            && item.error_message.as_deref().is_some_and(|why| {
                                why.contains(gwt_terminal::pty::NO_TERMINAL_LEFT)
                            })
                    });
                    let starting = items
                        .iter()
                        .any(|item| item.state == MonitorInboxState::Launching);
                    (short || !starting).then_some(short)
                },
                tasks: (!items.is_empty()).then(|| {
                    items
                        .iter()
                        .filter(|item| item.own_checks > 0)
                        .map(|item| (item.issue.number, item.issue.title.clone()))
                        .collect()
                }),
                asking: (items.iter())
                    .filter(|item| item.state == MonitorInboxState::NeedsHuman)
                    .map(|item| item.issue.number)
                    .collect(),
                open: (items.iter())
                    .filter(|item| {
                        !matches!(
                            item.state,
                            MonitorInboxState::Merged | MonitorInboxState::Released
                        )
                    })
                    .map(|item| item.issue.number)
                    .collect(),
            }),
            BackendEvent::WindowState {
                window_id, state, ..
            } => Some(Self::Window {
                project_key: project_key?,
                window_id: window_id.clone(),
                status: *state,
                ended: None,
            }),
            BackendEvent::TerminalStatus {
                id,
                status,
                detail,
                retryable,
                ..
            } => Some(Self::Window {
                project_key: project_key?,
                window_id: id.clone(),
                status: *status,
                ended: Some(WindowEnd {
                    detail: detail.clone(),
                    retryable: *retryable == Some(true),
                }),
            }),
            _ => None,
        }
    }
}

/// Signals waiting for the next refresh, oldest first.
#[derive(Debug, Default)]
pub(crate) struct NoticeSignals(VecDeque<NoticeSignal>);

impl NoticeSignals {
    pub(crate) fn push(&mut self, signal: NoticeSignal) {
        if self.0.len() >= MAX_WAITING {
            self.0.pop_front();
        }
        self.0.push_back(signal);
    }

    pub(crate) fn take(&mut self) -> Vec<NoticeSignal> {
        std::mem::take(&mut self.0).into()
    }
}

/// The agent a window shows.
#[derive(Debug, Clone, Copy)]
pub struct NoticeAgent<'a> {
    pub name: &'a str,
    pub issue_number: Option<u64>,
    /// Whether it is the project's own Project Manager.
    pub is_pm: bool,
    pub session_id: Option<&'a str>,
}

impl NoticeAgent<'_> {
    /// What names the agent, the surest first. A window gets another id when
    /// gwt starts again, so it names only what has nothing else, or had
    /// nothing else when its row was made.
    fn subjects(&self, window_id: &str) -> Vec<String> {
        if let Some(number) = self.issue_number {
            return vec![issue_subject(number)];
        }
        self.is_pm
            .then(|| "pm".to_owned())
            .into_iter()
            .chain(self.session_id.map(|id| format!("session:{id}")))
            .chain([window_id.to_owned()])
            .collect()
    }
}

/// What a page has to change; see [`BackendEvent::NoticeList`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeChange {
    pub full: bool,
    pub notices: Vec<Notice>,
    pub removed: Vec<String>,
    pub dropped: u64,
}

impl From<NoticeChange> for BackendEvent {
    fn from(change: NoticeChange) -> Self {
        BackendEvent::NoticeList {
            full: change.full,
            notices: change.notices,
            removed: change.removed,
            dropped: change.dropped,
        }
    }
}

#[derive(Debug, Default)]
struct Sent {
    revision: u64,
    projects: Vec<String>,
    rows: Vec<Notice>,
}

/// Every notice, newest first.
#[derive(Debug, Default)]
pub struct NoticeList {
    rows: Vec<Notice>,
    dropped: u64,
    /// Goes up with each change of a row.
    revision: u64,
    /// How each agent's window was last, and how it failed.
    windows: HashMap<String, (WindowProcessStatus, Option<String>)>,
    /// What each project's Issues said last, with the row it made.
    standing: HashMap<String, Standing>,
    /// The merged tasks each project was told to have for the person to check.
    checks: BTreeMap<String, Vec<u64>>,
    /// The tasks each project had handed back to the person last, and all that
    /// it had open.
    tasks: HashMap<String, (Vec<u64>, Vec<u64>)>,
    /// The projects whose tasks were read since gwt started.
    checks_read: HashSet<String>,
    /// Whether a project has a task that no terminal was left for, once its
    /// tasks were read.
    no_terminal: HashMap<String, bool>,
    sent: Option<Sent>,
    saver: Option<Saver>,
}

#[derive(Debug, Default)]
struct Standing {
    last_error: Option<String>,
    error_row: Option<String>,
    blackout: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedNotices {
    version: u32,
    dropped: u64,
    notices: Vec<Notice>,
    /// So that a check is told once, also when gwt starts again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    checks: BTreeMap<String, Vec<u64>>,
}

const LAUNCH_REQUESTED: &str = "Issues launch requested";
/// The title of a task that gwt gave up, as the list of tasks calls it.
const HANDED_BACK: &str = "This task is stuck";
/// The title that saved rows have from before that.
const HANDED_BACK_BEFORE: &str = "Needs your attention";
/// What gwt says when the independent review of a task starts.
pub const REVIEW_LAUNCHED: &str = "Issues independent review launched";

/// What the queue did with one task, in words for a person (FR-043). `None`
/// for its own housekeeping, which changes nothing about the task. A text that
/// is not known here stays as it is.
fn queue_news(text: &str) -> Option<String> {
    static TASK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^Issue #\d+:? +").expect("task prefix"));
    static TRY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^attempt (\d+)/(\d+) failed \((.+?)\): ").expect("failed try")
    });
    let own = &text[TASK.find(text).map_or(0, |found| found.end())..];
    if own.starts_with("released idle window ") || own.starts_with("launch binding moved ") {
        return None;
    }
    if let Some(tried) = TRY.captures(own) {
        let next = match &tried[3] {
            "retry scheduled" => "gwt tries it again by itself.",
            "waiting for the PM's decision" => "The Project Manager decides how it goes on.",
            _ => "gwt does not try it again by itself.",
        };
        return Some(format!("Try {} of {} failed. {next}", &tried[1], &tried[2]));
    }
    let known = match own {
        LAUNCH_REQUESTED => "The task started.",
        REVIEW_LAUNCHED => "Its review started.",
        "gate passed \u{2014} auto-merge armed" => {
            "It passed its checks and its review. It is merged by itself."
        }
        "merged autonomously" => "The change was merged.",
        _ if own.starts_with("closed after PR #") => {
            "The change was merged, and the task is finished."
        }
        "closed by the Project Manager as done" => {
            "The Project Manager closed this task as finished."
        }
        "closed by the Project Manager as not planned" => {
            "The Project Manager closed this task without doing it."
        }
        "closed by the Project Manager as a duplicate" => {
            "The Project Manager closed this task. Another one covers it."
        }
        _ if own.starts_with("launch hit transient infrastructure ") => {
            "It could not start this time. gwt tries it again by itself."
        }
        _ if own.starts_with("requeued") || own.starts_with("returned to the queue") => {
            "It went back into the queue."
        }
        _ if own.starts_with("steering requested ") => {
            "The Project Manager was asked to look at this task."
        }
        _ if own.starts_with("retry hold released ") => "It can start again.",
        _ if own.starts_with("answered ") => "It goes on with the answer.",
        _ if own.starts_with("failover: ") => "Another tool or account goes on with it.",
        _ if own.starts_with("gate closed for ") => {
            "It is not merged yet. Its checks or its review still need something."
        }
        _ => return Some(text.to_owned()),
    };
    Some(known.to_owned())
}

/// The dialog that opened or closed already answers the press.
const ANSWERS_ON_SCREEN: [&str; 2] = [SETTINGS_OPENED, SETTINGS_SAVED];
/// What gwt says when the scheduler's settings open and are saved.
pub const SETTINGS_OPENED: &str = "Scheduler settings opened";
pub const SETTINGS_SAVED: &str = "Scheduler settings saved";

/// Times, durations and the number of a repeated request vary between
/// occurrences of one cause. The page's `normalizeMonitorText` follows the
/// same rules (fixture `issue-notice-causes.json`).
fn cause(text: &str) -> String {
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?-u:\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2}))")
            .expect("time pattern")
    });
    static SPAN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u:\b\d+(?:\.\d+)?(?:ms|s)\b)").expect("duration pattern"));
    static STALL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r" for <duration> \(poll interval <duration>\)|; last scan at <time>")
            .expect("stall pattern")
    });
    static STEERING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?-u:(Issue #\d+ steering requested) \(\d+\):)").expect("steering pattern")
    });
    // The values in it change with every try.
    if is_record_conflict(text) {
        return "record-conflict".to_owned();
    }
    let text = TIME.replace_all(text.trim(), "<time>");
    let text = SPAN.replace_all(&text, "<duration>");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = STALL.replace_all(&text, "");
    STEERING.replace(&text, "$1:").into_owned()
}

/// A scan that went on with what it had is no failure.
fn scan_went_on(text: &str) -> bool {
    text.starts_with("scan continued:")
        && !text.contains("launch_suppressed")
        && text.contains("(continued_with_")
        && text.split("(continued_with_").skip(1).all(|rest| {
            rest.starts_with("stale_readback)") || rest.starts_with("previous_candidates)")
        })
}

/// What a closed window left behind (launch-flow-responsiveness AC-075). The
/// window's title stands before these words and the cause after them.
pub const CLOSED_PROGRAM_MAY_RUN: &str = "was closed, but gwt could not confirm that its program ended. It may still be running on this computer.";
pub const CLOSED_CLEANUP_FAILED: &str =
    "was closed and its program ended, but the clean-up after it failed.";

/// The words of such a notice, and the cause that stands in its details.
fn closed_window(text: &str) -> Option<(&str, &str)> {
    let (said, cause) = [CLOSED_PROGRAM_MAY_RUN, CLOSED_CLEANUP_FAILED]
        .iter()
        .find_map(|said| Some(text.split_at(text.find(said)? + said.len())))?;
    let cause = cause.trim();
    let inner = cause
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'));
    Some((said, inner.unwrap_or(cause)))
}

/// Why an agent waits when it asks nothing. Both come from the detail that gwt
/// writes for its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitReason {
    Limit,
    SignIn,
    /// gwt takes the work on with another account by itself.
    NextAccount,
    /// No account can take the work on until a person does something.
    NoAccount,
}

impl WaitReason {
    fn of(detail: &str) -> Option<Self> {
        if sign_in_reason(detail).is_some() {
            return Some(Self::SignIn);
        }
        if detail.contains(" usage limit reached")
            || detail.starts_with(crate::pm_limit::ACCOUNT_RESETS_AT)
            || detail == crate::pm_limit::ACCOUNT_RESET_UNKNOWN
        {
            return Some(Self::Limit);
        }
        if detail == crate::pm_limit::RESUMING_ELSEWHERE {
            return Some(Self::NextAccount);
        }
        detail
            .starts_with(crate::pm_limit::WAITING_TO_RESUME)
            .then_some(Self::NoAccount)
    }

    /// Nobody can answer a limit, so it is no decision.
    fn category(self) -> NotificationCategory {
        match self {
            Self::Limit | Self::NextAccount => NotificationCategory::Info,
            Self::SignIn | Self::NoAccount => NotificationCategory::Decision,
        }
    }

    fn level(self) -> &'static str {
        match self {
            Self::NextAccount => "info",
            Self::Limit => "warn",
            Self::SignIn | Self::NoAccount => "error",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Limit => "At its usage limit",
            Self::SignIn => "Sign in again",
            Self::NextAccount => "Changing its account",
            Self::NoAccount => "No account to go on with",
        }
    }

    /// `name` is the agent's, and `task` says whether it works on one.
    fn message(self, name: Option<&str>, task: bool) -> String {
        let name = name.unwrap_or("The task");
        let next = if task {
            "and it goes on. If it does not, open the task and put it back in the queue"
        } else {
            "then tell it to go on"
        };
        match self {
            Self::Limit => format!("{name} waits until the usage limit ends."),
            Self::SignIn => {
                format!("{name} stopped because its tool is signed out. Sign in again, {next}.")
            }
            Self::NextAccount => format!("{name} goes on with another account."),
            Self::NoAccount => {
                format!("{name} stopped because none of its accounts can take the work on. Open it to see what it needs.")
            }
        }
    }
}

/// The part of `text` that says a tool has to be signed in to again.
fn sign_in_reason(text: &str) -> Option<&str> {
    let refused = crate::scheduler::TOOL_SIGN_IN_REFUSAL;
    if let Some((_, reason)) = text.split_once(refused) {
        return Some(reason.trim());
    }
    let at = text.find(" reauthentication required")?;
    let start = text[..at].rfind(": ").map_or(0, |colon| colon + 2);
    Some(text[start..].trim())
}

/// What is said while no agent runs though tasks are ready.
const NO_AGENT: &str = "No implementation agent is running. Ready issues are waiting. Check your accounts and Tasks at once in Settings.";
/// The same while this computer has no terminal to start one in.
const NO_TERMINAL: &str = "No agent can start, because every terminal of this computer is in use. Close terminals you do not use, in gwt or in another app. gwt then tries the waiting tasks again. Start a task that stopped for this again in Tasks.";
/// How the scheduler says that the accounts are what stops every start.
const PROVIDERS_HELD: &str = "every launch candidate provider is held";

/// gwt's record of a project was changed outside of it. The text names inner
/// values and a command for agents; a person only opens the project.
const RECORD_CONFLICT: &str = "gwt found that its record of this project was changed outside of gwt, so nothing starts in it. Open the project to put it right.";

fn is_record_conflict(text: &str) -> bool {
    ["Agent mirror conflict", "Agent recovery floor conflict"]
        .iter()
        .any(|conflict| text.contains(conflict))
}

fn failure_message(text: &str) -> String {
    if is_record_conflict(text) {
        return RECORD_CONFLICT.to_owned();
    }
    if let Some((said, _)) = closed_window(text) {
        return said.to_owned();
    }
    let words = if text.starts_with("Issues scan stalled") {
        "gwt has not checked the tasks for a while. The task list may be out of date."
    } else if text.to_ascii_lowercase().contains("scan failed") {
        "gwt could not check the tasks. The task list may be out of date. gwt tries again by itself."
    } else if let Some(reason) = plain_reason(text) {
        return format!("Something gwt did for the tasks failed: {reason}");
    } else {
        "Something gwt did for the tasks failed. Open the details to see what went wrong."
    };
    words.to_owned()
}

/// The text itself where it is one short sentence written for a person: those
/// start with a capital letter, the messages of gwt's parts do not. The
/// page's `plainReason` follows the same rules (fixture
/// `issue-notice-causes.json`).
fn plain_reason(text: &str) -> Option<String> {
    let text = text.trim();
    let words = text.split(' ').count();
    let internal = |mark: char| "{}[]<>|=_\\`\n".contains(mark);
    let plain = text.chars().count() <= 160
        && words >= 4
        && text.starts_with(|first: char| first.is_ascii_uppercase())
        && !text.contains(internal)
        && !text.contains("::")
        && text.matches(": ").count() <= 1
        && !text.contains("://")
        && !text
            .split(' ')
            .any(|word| word.starts_with('/') || word.starts_with("~/"));
    plain.then(|| {
        let end = if text.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        format!("{text}{end}")
    })
}

const MACHINE: &str = "machine";

fn row_id(project_key: Option<&str>, parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part.len().to_le_bytes());
        digest.update(part);
    }
    let digest = hex::encode(digest.finalize());
    format!("{}:{}", project_key.unwrap_or(MACHINE), &digest[..24])
}

fn issue_subject(number: u64) -> String {
    format!("#{number}")
}

fn agent_row_id(project_key: &str, subject: &str, state: &str) -> String {
    row_id(Some(project_key), &["agent", state, subject])
}

impl NoticeList {
    /// Reads the rows kept at `path` and keeps writing them there. A file that
    /// cannot be read stays as it is until the next change.
    pub fn open(path: PathBuf) -> Self {
        let saved = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<SavedNotices>(&bytes)
                .ok()
                .filter(|saved| saved.version == FILE_VERSION)
                .or_else(|| {
                    tracing::warn!(path = %path.display(), "the kept notices could not be read");
                    None
                }),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "the kept notices could not be read");
                }
                None
            }
        };
        Self {
            saver: Saver::spawn(path),
            ..Self::from_saved(saved)
        }
    }

    fn from_saved(saved: Option<SavedNotices>) -> Self {
        let (rows, dropped, checks) = saved.map_or_else(Default::default, |saved| {
            (saved.notices, saved.dropped, saved.checks)
        });
        Self {
            rows,
            dropped,
            checks,
            ..Self::default()
        }
    }

    pub fn rows(&self) -> &[Notice] {
        &self.rows
    }

    fn changed(&mut self) {
        self.revision += 1;
    }

    fn keep(&self) {
        if let Some(saver) = &self.saver {
            saver.keep(self.saved());
        }
    }

    fn keep_change(&self) {
        if self.sent.as_ref().map_or(0, |sent| sent.revision) != self.revision {
            self.keep();
        }
    }

    /// Writes at once what the file does not have yet. A gwt that closes does
    /// this, or what came in its last second would be gone.
    pub fn keep_now(&self) {
        self.keep_change();
        if let Some(saver) = &self.saver {
            saver.unwritten.write();
        }
    }

    fn saved(&self) -> SavedNotices {
        SavedNotices {
            version: FILE_VERSION,
            dropped: self.dropped,
            checks: self.checks.clone(),
            notices: self
                .rows
                .iter()
                .map(|row| Notice {
                    details: None,
                    ..row.clone()
                })
                .collect(),
        }
    }

    /// Takes in one event. `agent` finds the agent of a window; a window
    /// without one makes no notice.
    pub fn observe<'a>(
        &mut self,
        signal: NoticeSignal,
        now: UtcTimestamp,
        agent: impl FnOnce(&str) -> Option<NoticeAgent<'a>>,
    ) {
        match signal {
            NoticeSignal::Issues {
                project_key,
                level,
                transition,
                message,
                issue_number,
            } => self.observe_issues(project_key, level, transition, &message, issue_number, now),
            NoticeSignal::Standing {
                project_key,
                last_error,
                blackout,
            } => self.observe_standing(project_key, last_error, blackout, now),
            NoticeSignal::Checks {
                project_key,
                tasks,
                asking,
                open,
                no_terminal,
            } => {
                // An empty list is also what a project says before it was read.
                if tasks.is_some() {
                    if let Some(no_terminal) = no_terminal {
                        self.observe_terminals(&project_key, no_terminal);
                    }
                    self.end_asked(&project_key, asking, open, now);
                }
                self.observe_checks(&project_key, tasks.as_deref(), now)
            }
            NoticeSignal::Window {
                project_key,
                window_id,
                status,
                ended,
            } => {
                if let Some(agent) = agent(&window_id) {
                    self.observe_window(&project_key, &window_id, status, ended, agent, now);
                }
            }
        }
    }

    fn observe_issues(
        &mut self,
        project_key: Option<String>,
        level: String,
        transition: Option<MonitorNotificationTransition>,
        text: &str,
        issue_number: Option<u64>,
        now: UtcTimestamp,
    ) {
        let text = text.trim();
        let failed = level == "error";
        if text.is_empty() || (failed && scan_went_on(text)) {
            return;
        }
        let waits = transition == Some(MonitorNotificationTransition::NeedsHuman);
        // The agent's own row tells it, with what to do. A start that a tool
        // refused is tried again, and fails until the person signs in.
        let asks = waits || text.contains(crate::scheduler::TOOL_SIGN_IN_REFUSAL);
        if let (true, Some(reason), Some(project_key), Some(number)) =
            (asks, sign_in_reason(text), &project_key, issue_number)
        {
            let mut row = Notice::new(
                agent_row_id(project_key, &issue_subject(number), "waiting"),
                Some(project_key.clone()),
                NotificationCategory::Decision,
                "error",
                WaitReason::SignIn.message(None, true),
                now,
            );
            row.title = Some(WaitReason::SignIn.title().to_owned());
            row.set_details(Some(reason));
            row.issue_number = issue_number;
            self.record_wait(row);
            return;
        }
        let message = match (failed, waits) {
            (true, true) => {
                "gwt stopped work on it and does not start it again by itself. The Project Manager looks at it. Open the task to see why."
                    .to_owned()
            }
            (true, false) => failure_message(text),
            (false, true) => text.to_owned(),
            (false, false) => match queue_news(text) {
                Some(news) => news,
                None => return,
            },
        };
        let reworded = !waits && message != text && text.contains(": ");
        let issue = issue_number.map_or_else(String::new, |number| number.to_string());
        let kind = if waits { "issues-waiting" } else { "issues" };
        let mut row = Notice::new(
            row_id(
                project_key.as_deref(),
                &[kind, &level, &issue, &cause(text)],
            ),
            project_key,
            NotificationCategory::for_monitor_notice(&level, transition),
            &level,
            message,
            now,
        );
        row.title = waits.then(|| HANDED_BACK.to_owned());
        let details = closed_window(text).map_or(text, |(_, cause)| cause);
        row.set_details(((failed || reworded) && !is_record_conflict(text)).then_some(details));
        row.issue_number = issue_number;
        // The same stall, and one more try to start the same issue, are no
        // news once they were read.
        if text.starts_with("Issues scan stalled") || (!waits && text == LAUNCH_REQUESTED) {
            row.unread = !self
                .rows
                .iter()
                .any(|kept| kept.id == row.id && !kept.unread && !kept.resolved);
        }
        self.record(row);
    }

    /// A task that was handed back is over when it is answered, put back or
    /// closed, and a tool that refused a task's start when that task is gone.
    /// The notice can come before the list that says the same, so a new one
    /// waits until a list had the task.
    fn end_asked(
        &mut self,
        project_key: &str,
        asking: Vec<u64>,
        open: Vec<u64>,
        now: UtcTimestamp,
    ) {
        const LIST_ARRIVES_WITHIN_SECS: i64 = 60;
        let (told, was_open) = self
            .tasks
            .get(project_key)
            .map_or((&[][..], &[][..]), |(asking, open)| (asking, open));
        let over: Vec<_> = (self.rows.iter())
            .filter(|row| row.project_key.as_deref() == Some(project_key) && !row.resolved)
            .filter(|row| {
                let Some(number) = row.issue_number else {
                    return false;
                };
                let known = now.whole_seconds_since(row.latest_at) >= LIST_ARRIVES_WITHIN_SECS;
                match row.title.as_deref() {
                    Some(HANDED_BACK | HANDED_BACK_BEFORE) => {
                        !asking.contains(&number) && (known || told.contains(&number))
                    }
                    Some(title) if title == WaitReason::SignIn.title() => {
                        row.window_id.is_none()
                            && !open.contains(&number)
                            && (known || was_open.contains(&number))
                    }
                    _ => false,
                }
            })
            .map(|row| row.id.clone())
            .collect();
        for id in over {
            self.resolve(&id);
        }
        self.tasks.insert(project_key.to_owned(), (asking, open));
    }

    /// One row for each merged task with a check that only the person makes. It
    /// is read when nothing is left to check. The list arrives often.
    ///
    /// `None` is a project without any task. That is also what a project says
    /// before its first scan, so it ends no notice until tasks were read, and
    /// it never makes one that was told before news again.
    fn observe_checks(
        &mut self,
        project_key: &str,
        tasks: Option<&[(u64, String)]>,
        now: UtcTimestamp,
    ) {
        if tasks.is_some() {
            self.checks_read.insert(project_key.to_owned());
        } else if !self.checks_read.contains(project_key) {
            return;
        }
        let scanned = tasks.is_some();
        let tasks = tasks.unwrap_or_default();
        let id_of = |number: u64| row_id(Some(project_key), &["checks", &number.to_string()]);
        let over: Vec<_> = self
            .rows
            .iter()
            .filter(|row| row.project_key.as_deref() == Some(project_key) && !row.resolved)
            .filter(|row| {
                row.issue_number.is_some_and(|number| {
                    row.id == id_of(number) && !tasks.iter().any(|(task, _)| *task == number)
                })
            })
            .map(|row| row.id.clone())
            .collect();
        for id in over {
            self.resolve(&id);
        }
        if !scanned {
            return;
        }
        let now_open = tasks.iter().map(|(number, _)| *number).collect();
        let told = self.checks.insert(project_key.to_owned(), now_open);
        for (number, title) in tasks {
            let id = id_of(*number);
            // One that was dismissed stays away, and one kept over a restart
            // is not told again.
            if self.is_open(&id) || told.as_ref().is_some_and(|told| told.contains(number)) {
                continue;
            }
            let mut row = Notice::new(
                id,
                Some(project_key.to_owned()),
                NotificationCategory::Decision,
                "info",
                format!("“{title}” is merged. Open it to check what only you can check."),
                now,
            );
            row.title = Some("Ready for you to check".to_owned());
            row.issue_number = Some(*number);
            self.record(row);
        }
    }

    /// An agent has one row for what it waits for. A better word on the same
    /// wait takes the row's place, and is not one more wait.
    fn record_wait(&mut self, row: Notice) {
        if let Some(kept) = self
            .rows
            .iter()
            .find(|kept| kept.id == row.id && !kept.resolved)
        {
            if kept.title == row.title {
                return;
            }
            let id = row.id.clone();
            self.remove(|kept| kept.id == id);
        }
        self.record(row);
    }

    /// Why no agent runs is known from the tasks, which are reported apart from
    /// the state of the project: the row says the reason known now (FR-049).
    fn observe_terminals(&mut self, project_key: &str, no_terminal: bool) {
        self.no_terminal.insert(project_key.to_owned(), no_terminal);
        self.tell_why_no_agent_runs(project_key);
    }

    /// `None` while the tasks, which know it, were not read.
    fn why_no_agent_runs(&self, project_key: &str, blackout: &str) -> Option<&'static str> {
        if blackout.contains(PROVIDERS_HELD) {
            return Some(NO_AGENT);
        }
        self.no_terminal.get(project_key).map(|full| match full {
            true => NO_TERMINAL,
            false => NO_AGENT,
        })
    }

    fn tell_why_no_agent_runs(&mut self, project_key: &str) {
        let blackout = (self.standing.get(project_key)).and_then(|now| now.blackout.as_deref());
        let Some(why) = blackout.and_then(|text| self.why_no_agent_runs(project_key, text)) else {
            return;
        };
        let id = row_id(Some(project_key), &["issues-blackout"]);
        self.update(|row| {
            let other = row.id == id
                && !row.resolved
                && row.message != why
                && [NO_AGENT, NO_TERMINAL].contains(&row.message.as_str());
            if other {
                row.message = why.to_owned();
            }
            other
        });
    }

    /// A state that lasts: it makes one row when it begins, and reads it when
    /// it ends. Status arrives often and mostly says the same.
    fn observe_standing(
        &mut self,
        project_key: String,
        last_error: Option<String>,
        blackout: Option<String>,
        now: UtcTimestamp,
    ) {
        let told = |text: Option<String>| {
            text.map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty())
        };
        let (last_error, blackout) = (told(last_error), told(blackout));
        if !last_error.as_deref().is_some_and(is_record_conflict) {
            // A project that reports its tasks could read its record.
            self.update(|row| {
                let ends = row.project_key.as_ref() == Some(&project_key)
                    && row.message == RECORD_CONFLICT
                    && !row.resolved;
                row.resolved |= ends;
                row.unread &= !ends;
                ends
            });
        }
        let first = !self.standing.contains_key(&project_key);
        let mut standing = self.standing.remove(&project_key).unwrap_or_default();
        let blackout_row = row_id(Some(&project_key), &["issues-blackout"]);
        if standing.blackout.is_some() != blackout.is_some() || first {
            match &blackout {
                None => self.resolve(&blackout_row),
                // After a restart of gwt the same state is reported again. A
                // row from before rows named their state learns it here.
                Some(_) if first && self.is_open(&blackout_row) => self.update(|row| {
                    let learns = row.id == blackout_row && row.state.is_none();
                    if learns {
                        row.state = Some(NoticeState::NoAgent);
                    }
                    learns
                }),
                Some(text) => {
                    // Tasks that are not ready say themselves what they need.
                    let plain = text.starts_with(crate::scheduler::NOTHING_READY);
                    let mut row = Notice::new(
                        blackout_row,
                        Some(project_key.clone()),
                        NotificationCategory::Info,
                        "error",
                        if plain {
                            text.clone()
                        } else {
                            self.why_no_agent_runs(&project_key, text)
                                .unwrap_or(NO_AGENT)
                                .to_owned()
                        },
                        now,
                    );
                    row.set_details((!plain).then_some(text.as_str()));
                    row.state = Some(NoticeState::NoAgent);
                    self.record(row);
                }
            }
        }
        standing.blackout = blackout;
        if first {
            // A failure from before gwt started again is over unless it is
            // reported now.
            let still = last_error.as_deref();
            self.update(|row| {
                let ends = row.state == Some(NoticeState::IssuesFailure)
                    && row.project_key.as_ref() == Some(&project_key)
                    && !row.resolved
                    && !still.is_some_and(|text| {
                        row.id == row_id(Some(&project_key), &["issues", "error", "", &cause(text)])
                    });
                row.resolved |= ends;
                row.unread &= !ends;
                ends
            });
        }
        if standing.last_error.as_deref().map(cause) != last_error.as_deref().map(cause) {
            if let Some(row) = standing.error_row.take() {
                self.resolve(&row);
            }
            if let Some(text) = last_error
                .as_deref()
                .filter(|text| !scan_went_on(text) && sign_in_reason(text).is_none())
            {
                let id = row_id(Some(&project_key), &["issues", "error", "", &cause(text)]);
                // The same failure usually arrived as a notice of its own.
                let told = self.rows.iter().find(|row| {
                    row.project_key.as_ref() == Some(&project_key)
                        && !row.resolved
                        && (row.id == id
                            || row
                                .details
                                .as_deref()
                                .is_some_and(|told| text.ends_with(told)))
                });
                let id = told.map_or(id, |row| row.id.clone());
                if told.is_some() {
                    self.update(|row| {
                        let first = row.id == id && row.state.is_none();
                        if first {
                            row.state = Some(NoticeState::IssuesFailure);
                        }
                        first
                    });
                } else {
                    let mut row = Notice::new(
                        id.clone(),
                        Some(project_key.clone()),
                        NotificationCategory::Info,
                        "error",
                        failure_message(text),
                        now,
                    );
                    row.set_details((!is_record_conflict(text)).then_some(text));
                    row.state = Some(NoticeState::IssuesFailure);
                    self.record(row);
                }
                standing.error_row = Some(id);
            }
            standing.last_error = last_error;
        }
        self.standing.insert(project_key.clone(), standing);
        self.tell_why_no_agent_runs(&project_key);
    }

    /// The id of the agent's row for `state`. A row it has already moves to
    /// this id, and to its window where the one it names has not been heard of
    /// since gwt started.
    fn agent_row(
        &mut self,
        project_key: &str,
        window_id: &str,
        subjects: &[String],
        state: &str,
    ) -> String {
        let ids: Vec<_> = subjects
            .iter()
            .map(|subject| agent_row_id(project_key, subject, state))
            .collect();
        let Some(kept) = self.rows.iter_mut().find(|row| ids.contains(&row.id)) else {
            return ids[0].clone();
        };
        let moved = kept
            .window_id
            .as_deref()
            .is_some_and(|id| id != window_id && !self.windows.contains_key(id));
        if moved {
            kept.window_id = Some(window_id.to_owned());
        }
        let renamed = kept.id != ids[0];
        kept.id.clone_from(&ids[0]);
        self.remove(|row| ids[1..].contains(&row.id));
        if moved || renamed {
            self.changed();
        }
        ids[0].clone()
    }

    fn observe_window(
        &mut self,
        project_key: &str,
        window_id: &str,
        status: WindowProcessStatus,
        ended: Option<WindowEnd>,
        agent: NoticeAgent<'_>,
        now: UtcTimestamp,
    ) {
        let failed = status == WindowProcessStatus::Error;
        if failed && ended.is_none() {
            return;
        }
        let subjects = agent.subjects(window_id);
        let waiting_id = self.agent_row(project_key, window_id, &subjects, "waiting");
        let failed_id = self.agent_row(project_key, window_id, &subjects, "failed");
        // The state alone comes with no reason, and takes none back.
        let waits_on = ended.is_none()
            && status == WindowProcessStatus::Waiting
            && self
                .windows
                .get(window_id)
                .is_some_and(|(before, _)| *before == status);
        if waits_on {
            return;
        }
        let end = ended.unwrap_or(WindowEnd {
            detail: None,
            retryable: false,
        });
        let failed = failed && !end.retryable;
        let reason = (status == WindowProcessStatus::Waiting)
            .then(|| end.detail.as_deref().and_then(WaitReason::of))
            .flatten();
        let detail = end
            .detail
            .map(|detail| detail.trim().to_owned())
            .filter(|detail| (failed || reason.is_some()) && !detail.is_empty());
        let now_is = (status, detail.clone());
        // gwt tries again by itself, so the next failure is news.
        let before = if end.retryable {
            self.windows.remove(window_id)
        } else {
            self.windows.insert(window_id.to_owned(), now_is.clone())
        };
        if before.as_ref() == Some(&now_is) {
            return;
        }
        let ran_on = matches!(
            status,
            WindowProcessStatus::Running
                | WindowProcessStatus::Starting
                | WindowProcessStatus::Idle
                | WindowProcessStatus::Waiting
        );
        // An earlier window of the same issue says nothing about its successor.
        let speaks_for = |row: &Notice| ran_on || row.window_id.as_deref() == Some(window_id);
        if !failed {
            self.remove(|row| row.id == failed_id && speaks_for(row));
        }
        if status != WindowProcessStatus::Waiting {
            self.update(|row| {
                if row.id == waiting_id && speaks_for(row) && !row.resolved {
                    row.resolved = true;
                    row.unread = false;
                    return true;
                }
                false
            });
        }
        let (id, category, level, title, message) = if failed {
            // After a restart of gwt the same failure is reported again.
            if before.is_none()
                && self
                    .rows
                    .iter()
                    .any(|row| row.id == failed_id && row.window_id.as_deref() == Some(window_id))
            {
                return;
            }
            (
                failed_id,
                NotificationCategory::Info,
                "error",
                "Agent error",
                format!("{} hit an error.", agent.name),
            )
        } else if status == WindowProcessStatus::Waiting {
            let (category, level, title, message) = match reason {
                Some(reason) => (
                    reason.category(),
                    reason.level(),
                    reason.title(),
                    reason.message(Some(agent.name), agent.issue_number.is_some()),
                ),
                // After a restart of gwt the same wait is reported again.
                None if before.is_none() && self.is_open(&waiting_id) => return,
                None => (
                    NotificationCategory::Decision,
                    "warn",
                    "Waiting for input",
                    format!("{} is waiting for your input.", agent.name),
                ),
            };
            (waiting_id, category, level, title, message)
        } else {
            return;
        };
        let mut row = Notice::new(
            id,
            Some(project_key.to_owned()),
            category,
            level,
            message,
            now,
        );
        row.title = Some(title.to_owned());
        row.set_details(detail.as_deref().map(|text| {
            if is_record_conflict(text) {
                RECORD_CONFLICT
            } else {
                text
            }
        }));
        row.issue_number = agent.issue_number;
        row.window_id = Some(window_id.to_owned());
        if reason.is_some() {
            self.record_wait(row);
        } else {
            self.record(row);
        }
    }

    /// The window is gone, and its failure with it.
    pub fn forget_window(&mut self, window_id: &str) {
        self.windows.remove(window_id);
        self.remove(|row| row.level == "error" && row.window_id.as_deref() == Some(window_id));
        // Nobody waits in it any more.
        self.update(|row| {
            let ends = row.category == NotificationCategory::Decision
                && row.window_id.as_deref() == Some(window_id)
                && !row.resolved;
            row.resolved |= ends;
            row.unread &= !ends;
            ends
        });
    }

    fn is_open(&self, id: &str) -> bool {
        self.rows.iter().any(|row| row.id == id && !row.resolved)
    }

    /// What the row told of is over, so there is nothing left to read.
    fn resolve(&mut self, id: &str) {
        self.update(|row| {
            let ends = row.id == id && !row.resolved;
            row.resolved |= ends;
            row.unread &= !ends;
            ends
        });
    }

    /// Puts the row first, with one more occurrence.
    fn record(&mut self, mut row: Notice) {
        if let Some(index) = self.rows.iter().position(|kept| kept.id == row.id) {
            let kept = self.rows.remove(index);
            row.count = kept.count;
            row.times = kept.times;
            row.state = row.state.or(kept.state.filter(|_| !kept.resolved));
        }
        row.count += 1;
        row.times.push(row.latest_at);
        let extra = row.times.len().saturating_sub(MAX_TIMES);
        row.times.drain(..extra);
        let project_key = row.project_key.clone();
        self.rows.insert(0, row);
        let mut kept = 0;
        let before = self.rows.len();
        self.rows.retain(|row| {
            kept += usize::from(row.project_key == project_key);
            row.project_key != project_key || kept <= MAX_ROWS
        });
        self.dropped += (before - self.rows.len()) as u64;
        self.changed();
    }

    fn remove(&mut self, gone: impl Fn(&Notice) -> bool) {
        let before = self.rows.len();
        self.rows.retain(|row| !gone(row));
        if self.rows.len() != before {
            self.changed();
        }
    }

    fn update(&mut self, mut change: impl FnMut(&mut Notice) -> bool) {
        let mut changed = false;
        for row in &mut self.rows {
            changed |= change(row);
        }
        if changed {
            self.changed();
        }
    }

    /// A person read or dismissed rows. Unknown ids are gone already.
    pub fn apply(&mut self, ids: &[String], action: NoticeAction) {
        let ids: HashSet<_> = ids.iter().map(String::as_str).collect();
        match action {
            NoticeAction::Read => self.update(|row| {
                let read = row.unread && ids.contains(row.id.as_str());
                row.unread &= !read;
                read
            }),
            NoticeAction::Dismiss => self.remove(|row| ids.contains(row.id.as_str())),
        }
    }

    /// The rows of the open projects and of this machine.
    fn shown(&self, projects: &[String]) -> Vec<Notice> {
        self.rows
            .iter()
            .filter(|row| {
                row.project_key
                    .as_ref()
                    .is_none_or(|key| projects.contains(key))
            })
            .cloned()
            .collect()
    }

    /// The change since the last one, for every page. `projects` are the open
    /// ones: a closed project's rows wait until it is open again.
    pub fn change(&mut self, projects: Vec<String>) -> Option<NoticeChange> {
        let full = self.sent.is_none();
        if let Some(sent) = &self.sent {
            if sent.revision == self.revision && sent.projects == projects {
                return None;
            }
        }
        self.keep_change();
        let rows = self.shown(&projects);
        let before = self.sent.replace(Sent {
            revision: self.revision,
            projects,
            rows: rows.clone(),
        });
        let before = before.map(|sent| sent.rows).unwrap_or_default();
        if full {
            return Some(self.whole());
        }
        let had: HashMap<_, _> = before.iter().map(|row| (row.id.as_str(), row)).collect();
        let has: HashSet<_> = rows.iter().map(|row| row.id.as_str()).collect();
        let change = NoticeChange {
            full: false,
            removed: before
                .iter()
                .filter(|row| !has.contains(row.id.as_str()))
                .map(|row| row.id.clone())
                .collect(),
            notices: rows
                .iter()
                .filter(|row| had.get(row.id.as_str()) != Some(row))
                .cloned()
                .collect(),
            dropped: self.dropped,
        };
        (!change.notices.is_empty() || !change.removed.is_empty()).then_some(change)
    }

    /// Everything for a page that just connected: what the others have, so
    /// that the changes that follow fit it as well.
    pub fn whole_for_new_page(&mut self, projects: impl FnOnce() -> Vec<String>) -> NoticeChange {
        if self.sent.is_none() {
            self.change(projects());
        }
        self.whole()
    }

    fn whole(&self) -> NoticeChange {
        NoticeChange {
            full: true,
            notices: self
                .sent
                .as_ref()
                .map(|sent| sent.rows.clone())
                .unwrap_or_default(),
            removed: Vec::new(),
            dropped: self.dropped,
        }
    }
}

fn save(path: &Path, notices: &SavedNotices) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    gwt_core::atomic_file::write_atomic_private(path, &serde_json::to_vec(notices)?)
}

/// The newest rows, until they are in the file.
#[derive(Debug)]
struct Unwritten {
    path: PathBuf,
    newest: Mutex<Option<SavedNotices>>,
    /// Held for a whole write, so that no older rows end up over newer ones.
    writing: Mutex<()>,
}

impl Unwritten {
    fn write(&self) {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let newest = self
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(notices) = newest else { return };
        if let Err(error) = save(&self.path, &notices) {
            tracing::warn!(%error, "the notices could not be kept");
            // The next write takes them along, at the latest when gwt closes.
            let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
            newest.get_or_insert(notices);
        }
    }
}

/// Writes the newest rows on a thread of its own, at most once a second.
#[derive(Debug)]
struct Saver {
    unwritten: Arc<Unwritten>,
    wake: mpsc::SyncSender<()>,
}

impl Saver {
    fn spawn(path: PathBuf) -> Option<Self> {
        let unwritten = Arc::new(Unwritten {
            path,
            newest: Mutex::default(),
            writing: Mutex::default(),
        });
        let (wake, woken) = mpsc::sync_channel(1);
        let waiting = unwritten.clone();
        let spawned = std::thread::Builder::new()
            .name("gwt-notices".into())
            .spawn(move || {
                while woken.recv().is_ok() {
                    waiting.write();
                    std::thread::sleep(SAVE_INTERVAL);
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the notices cannot be kept");
            return None;
        }
        Some(Self { unwritten, wake })
    }

    fn keep(&self, notices: SavedNotices) {
        *self
            .unwritten
            .newest
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(notices);
        // A full channel has a wake-up on its way already.
        let _ = self.wake.try_send(());
    }
}

#[cfg(test)]
mod tests;
