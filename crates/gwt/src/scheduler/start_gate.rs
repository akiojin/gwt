//! What waits for the user's own answer before an Issue may start (the
//! first-run-setup specification, FR-026 and FR-028): the first order of a
//! newly opened project, and an Issue whose author cannot write to the
//! repository. Both apply only while the overall PM is in use (FR-033).
use super::*;
use crate::execution_environments;
use gwt_core::decision_queue::{self as queue, StartAnswer, StartQuestion};
use gwt_core::pm_authorization::OperationScope;
use gwt_core::timestamp::UtcTimestamp;

const FIRST_ORDER_SCOPE: &str = "issue.monitor.first_order";
const OUTSIDE_ISSUE_SCOPE: &str = "issue.monitor.outside_issue";
const FIRST_ORDER_OPTIONS: [&str; 2] = ["Start in this order", "Change it first"];
/// What the first order asks, by what a yes does (FR-051). Only a question
/// that says so starts the work.
const FIRST_ORDER_ON_A_PLAN: &str = "Start this project's work in this order? As soon as you agree, gwt starts the tasks that are ready, and they use up your plan.";
const FIRST_ORDER_ON_A_PLAN_AND_BY_USE: &str = "Start this project's work in this order? As soon as you agree, gwt starts the tasks that are ready. They use up your plan, and you are billed for what runs on the accounts you turned on that bill each use.";
const FIRST_ORDER_PAID_BY_USE: &str = "Start this project's work in this order? As soon as you agree, gwt starts the tasks that are ready, and you are billed for what they use.";
const FIRST_ORDER_BY_HAND: &str = "Start this project's work in this order? Nothing starts by itself after you agree. You start it with Start on the project.";
const FIRST_ORDERS_THAT_START: [&str; 3] = [
    FIRST_ORDER_ON_A_PLAN,
    FIRST_ORDER_ON_A_PLAN_AND_BY_USE,
    FIRST_ORDER_PAID_BY_USE,
];
const OUTSIDE_ISSUE_OPTIONS: [&str; 2] = ["Start this issue", "Do not start it"];

/// The list of people who can write is read again after this long.
const WRITERS_REFRESH_SECS: i64 = 6 * 60 * 60;
/// Sooner when an open Issue's author is not on it, or the last read failed.
const WRITERS_RETRY_SECS: i64 = 10 * 60;
/// A list this old no longer confirms anybody.
const WRITERS_VALID_SECS: i64 = 24 * 60 * 60;

/// Prefix of the exclusion reason while the first order waits.
pub(super) const FIRST_ORDER_WAIT: &str = "first_order_wait";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueStartGate {
    /// Present once the project was opened for the first time under this rule.
    /// A project from before it has none, and never waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_order: Option<FirstOrder>,
    /// Present while an Issue's author must be able to write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    writers: Option<RepositoryWriters>,
    /// Digests of the outside Issues the user agreed to, as they read then.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    agreed_outside: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FirstOrder {
    opened_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agreed_at: Option<String>,
    /// The question the user said yes to, until the project is started: by gwt
    /// where the question said so, by a person otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to_start: Option<String>,
}

/// Who can push to the repository, in lower case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct RepositoryWriters {
    #[serde(default)]
    logins: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tried_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn older_than(at: Option<&str>, now: UtcTimestamp, secs: i64) -> bool {
    at.and_then(parse_rfc3339_utc)
        .is_none_or(|at| !(0..secs).contains(&now.whole_seconds_since(at)))
}

impl RepositoryWriters {
    fn can_write(&self, author: &str) -> bool {
        !older_than(
            self.confirmed_at.as_deref(),
            UtcTimestamp::now(),
            WRITERS_VALID_SECS,
        ) && self.logins.contains(&author.to_ascii_lowercase())
    }

    fn is_due(&self, now: UtcTimestamp, unknown_author: bool) -> bool {
        older_than(self.tried_at.as_deref(), now, WRITERS_REFRESH_SECS)
            || ((unknown_author || self.error.is_some())
                && older_than(self.tried_at.as_deref(), now, WRITERS_RETRY_SECS))
    }
}

/// What the user agreed to: this Issue as it read then. Ticked boxes do not
/// count, because gwt ticks them itself while it works.
fn outside_digest(issue: &SchedulerIssue) -> String {
    let body = issue
        .body
        .as_deref()
        .unwrap_or_default()
        .lines()
        .map(|line| {
            line.trim_end()
                .replacen("- [x]", "- [ ]", 1)
                .replacen("- [X]", "- [ ]", 1)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let read = serde_json::json!([
        issue.number,
        issue
            .author_login
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase(),
        issue.title.trim(),
        body.trim(),
    ]);
    format!("{:x}", Sha256::digest(read.to_string().as_bytes()))
}

/// Whether an agent of this computer wrote `issue` with its own GitHub App
/// (github-identity-separation FR-021, FR-047).
pub(super) fn written_by_own_app(issue: &SchedulerIssue) -> bool {
    match issue.author_login.as_deref().unwrap_or_default() {
        // How GitHub shows the author once the App is deleted.
        "" | "ghost" => issue
            .url
            .as_deref()
            .and_then(|url| url.strip_prefix("https://github.com/"))
            .and_then(|path| path.split_once("/issues/"))
            .is_some_and(|(repository, _)| {
                gwt_core::github_identity::is_from_removed_app(repository, issue.number)
            }),
        author => gwt_core::github_identity::is_own_app(author),
    }
}

impl IssueStartGate {
    pub fn is_open(&self) -> bool {
        *self == Self::default()
    }

    pub fn waits_for_first_order(&self) -> bool {
        self.first_order
            .as_ref()
            .is_some_and(|order| order.agreed_at.is_none())
    }

    pub(super) fn first_order_exclusion(&self) -> Option<String> {
        self.waits_for_first_order().then(|| {
            format!("{FIRST_ORDER_WAIT}: nothing starts in this project until the user agrees to the first order; the PM asks with issue.monitor.first_order.propose")
        })
    }

    /// Why `issue` waits for the user, or `None` when a writer wrote it or
    /// the user agreed to it as it reads now.
    pub(super) fn outside_exclusion(&self, issue: &SchedulerIssue) -> Option<String> {
        let writers = self.writers.as_ref()?;
        let author = issue
            .author_login
            .as_deref()
            .filter(|author| !author.is_empty());
        if author.is_some_and(|author| writers.can_write(author))
            || written_by_own_app(issue)
            || self.agreed_outside.contains(&outside_digest(issue))
        {
            return None;
        }
        Some(format!(
            "outside_author: {} is not confirmed to have write access to this repository; the PM reads the Issue and asks the user with issue.monitor.outside_issue.ask",
            author.unwrap_or("its author")
        ))
    }
}

impl SchedulerState {
    pub(super) fn candidate_exclusion(
        &self,
        issue: &SchedulerIssue,
    ) -> Option<(MonitorInboxState, String)> {
        scheduler_candidate_exclusion(issue, self.source_repository)
            .or_else(|| self.outside_exclusion(issue))
    }

    /// gwt's own repository keeps its stricter rule.
    pub(super) fn outside_exclusion(
        &self,
        issue: &SchedulerIssue,
    ) -> Option<(MonitorInboxState, String)> {
        if self.source_repository != SchedulerSourceRepository::Other {
            return None;
        }
        self.start_gate
            .outside_exclusion(issue)
            .map(|reason| (MonitorInboxState::SourceExcluded, reason))
    }

    /// Hold every unconfirmed author from the first scan on, before the list
    /// of writers was read. Reads no network and takes no lock.
    pub fn require_known_authors(&mut self) {
        if crate::overall_pm::enabled() {
            self.start_gate.writers.get_or_insert_with(Default::default);
        }
    }

    fn unknown_open_author(&self) -> bool {
        self.inbox.iter().any(|item| {
            item.issue.state == SchedulerIssueState::Open
                && self.start_gate.outside_exclusion(&item.issue).is_some()
        })
    }
}

/// Hold a project gwt has never opened until the user agrees to its first
/// order. `known` says that gwt already keeps records of it.
pub fn hold_until_first_order(project_root: &Path, known: bool) -> io::Result<()> {
    if known || !crate::overall_pm::enabled() {
        return Ok(());
    }
    let path = scheduler_prefs_path_for_repo_path(project_root);
    try_mutate_scheduler_prefs(&path, |prefs| {
        if prefs.start_gate.first_order.is_none() {
            prefs.start_gate.first_order = Some(FirstOrder {
                opened_at: UtcTimestamp::now().to_rfc3339(),
                agreed_at: None,
                to_start: None,
            });
            // Automatic work starts on in a new project (FR-027). Nothing runs
            // before the first order is agreed all the same.
            prefs
                .set_autonomous_mode_with_effect_revocation(true)
                .ok_or_else(|| io::Error::other("Issues authority epoch overflow"))?;
        }
        prefs
            .start_gate
            .writers
            .get_or_insert_with(Default::default);
        Ok(())
    })
    .map(|_| ())
}

/// Take over the user's answers and read who can write when that is due. With
/// the overall PM off, nothing waits. `read_writers` answers one `gh api`
/// listing of the repository's collaborators.
pub fn refresh_start_gate(
    project_root: &Path,
    monitor: &mut SchedulerState,
    read_writers: impl FnOnce() -> Result<BTreeSet<String>, String>,
) -> io::Result<()> {
    let before = monitor.start_gate.clone();
    let mut gate = before.clone();
    if crate::overall_pm::enabled() {
        take_answers(project_root, &mut gate)?;
        monitor.start_gate = gate.clone();
        let now = UtcTimestamp::now();
        let unknown = monitor.unknown_open_author();
        let writers = gate.writers.get_or_insert_with(Default::default);
        if monitor.source_repository == SchedulerSourceRepository::Other
            && writers.is_due(now, unknown)
        {
            writers.tried_at = Some(now.to_rfc3339());
            match read_writers() {
                Ok(logins) => {
                    writers.logins = logins;
                    writers.confirmed_at = writers.tried_at.clone();
                    writers.error = None;
                }
                Err(error) => {
                    writers.error = Some(gwt_core::error_ledger::sanitize_error_message(&error));
                }
            }
        }
    } else {
        gate = IssueStartGate::default();
    }
    if gate != before {
        let path = scheduler_prefs_path_for_repo_path(project_root);
        let enabled = crate::overall_pm::enabled();
        let (prefs, ()) = try_mutate_scheduler_prefs(&path, |prefs| {
            if enabled {
                prefs.accept_start_answers(gate);
            } else {
                prefs.start_gate = gate;
            }
            Ok(())
        })?;
        monitor.start_gate = prefs.start_gate;
    }
    Ok(())
}

/// Take over an answer the moment it is given instead of at the next scan.
pub fn take_start_answers(project_root: &Path) -> io::Result<()> {
    let path = scheduler_prefs_path_for_repo_path(project_root);
    let gate = load_scheduler_prefs(&path)?.start_gate;
    if gate.is_open() {
        return Ok(());
    }
    let mut answered = gate.clone();
    take_answers(project_root, &mut answered)?;
    if answered != gate {
        try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.accept_start_answers(answered);
            Ok(())
        })?;
    }
    Ok(())
}

impl SchedulerPrefs {
    fn accept_start_answers(&mut self, gate: IssueStartGate) {
        self.start_gate.join(gate);
        if self.enabled {
            // A person pressed Start while the question waited.
            self.start_gate.person_switched();
        }
    }

    /// Why a switch-on that no person made is refused.
    pub fn switch_on_refusal(
        &self,
        enabled: Option<bool>,
        autonomous_mode: Option<bool>,
    ) -> Option<&'static str> {
        self.person_stops
            .refusal(enabled, autonomous_mode)
            .or_else(|| {
                let waits = enabled == Some(true) && self.start_gate.waits_for_a_start();
                waits.then_some(
                    "first_order_waits: this project starts with the user's own yes to its first \
                     order where the question says so, and otherwise with their Start on the \
                     project. Nothing changed. Do not try again; tell them what it waits for",
                )
            })
    }
}

impl IssueStartGate {
    /// Whether nobody has started this project yet: the first order still
    /// waits, or the start after it does.
    fn waits_for_a_start(&self) -> bool {
        self.first_order
            .as_ref()
            .is_some_and(|order| order.agreed_at.is_none() || order.to_start.is_some())
    }

    /// A person started or stopped the project, so the yes starts nothing more.
    pub(super) fn person_switched(&mut self) {
        if let Some(order) = self.first_order.as_mut() {
            order.to_start = None;
        }
    }

    /// The yes starts nothing any more, and neither does the PM: only Start.
    pub(super) fn leave_the_start_to_a_person(&mut self) {
        let order = self.first_order.as_mut();
        if let Some(waits) = order.and_then(|order| order.to_start.as_mut()) {
            *waits = FIRST_ORDER_BY_HAND.into();
        }
    }

    /// Answers only ever add up, and the newer list of writers wins.
    fn join(&mut self, other: Self) {
        if self.waits_for_first_order() || self.first_order.is_none() {
            self.first_order = other.first_order.or_else(|| self.first_order.take());
        }
        if self
            .writers
            .as_ref()
            .and_then(|writers| writers.tried_at.clone())
            <= other
                .writers
                .as_ref()
                .and_then(|writers| writers.tried_at.clone())
        {
            self.writers = other.writers;
        }
        self.agreed_outside.extend(other.agreed_outside);
    }
}

fn take_answers(project_root: &Path, gate: &mut IssueStartGate) -> io::Result<()> {
    if let Some(order) = gate
        .first_order
        .as_mut()
        .filter(|order| order.agreed_at.is_none())
    {
        let agreed = queue::start_answers(project_root, FIRST_ORDER_SCOPE)
            .map_err(io::Error::other)?
            .into_iter()
            .find_map(|(_, answer)| match answer {
                StartAnswer::Agreed {
                    answered_at,
                    question,
                } => Some((answered_at.to_rfc3339(), question)),
                _ => None,
            });
        (order.agreed_at, order.to_start) = agreed.unzip();
    }
    gate.agreed_outside.extend(
        queue::start_answers(project_root, OUTSIDE_ISSUE_SCOPE)
            .map_err(io::Error::other)?
            .into_iter()
            .filter(|(_, answer)| matches!(answer, StartAnswer::Agreed { .. }))
            .map(|(scope, _)| scope.params_sha256),
    );
    Ok(())
}

/// Where one question stands, as the PM reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StartQuestionState {
    NotAsked,
    Waiting,
    Agreed,
    /// The user chose the other option or wrote something else.
    Answered {
        answer: String,
    },
}

impl From<Option<StartAnswer>> for StartQuestionState {
    fn from(answer: Option<StartAnswer>) -> Self {
        match answer {
            None => Self::NotAsked,
            Some(StartAnswer::Waiting) => Self::Waiting,
            Some(StartAnswer::Agreed { .. }) => Self::Agreed,
            Some(StartAnswer::Other { text }) => Self::Answered { answer: text },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeldOutsideIssue {
    pub issue_number: u64,
    pub title: String,
    pub author: Option<String>,
    pub question: StartQuestionState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartGateView {
    /// Absent when this project never waited for a first order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_order: Option<StartQuestionState>,
    /// Open Issues that wait because of their author.
    pub outside_issues: Vec<HeldOutsideIssue>,
    /// Why the list of people with write access could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub writers_error: Option<String>,
}

fn load_gate(project_root: &Path) -> io::Result<(SchedulerState, IssueStartGate)> {
    let prefs = load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(project_root))?;
    let mut gate = prefs.start_gate.clone();
    if crate::overall_pm::enabled() {
        take_answers(project_root, &mut gate)?;
    } else {
        gate = IssueStartGate::default();
    }
    let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
    crate::scheduler_worker::bind_scheduler_source_repository(&mut monitor, project_root);
    monitor.start_gate = gate.clone();
    Ok((monitor, gate))
}

pub fn read_start_gate(project_root: &Path) -> io::Result<StartGateView> {
    let (monitor, gate) = load_gate(project_root)?;
    let first_order = match &gate.first_order {
        None => None,
        Some(order) if order.agreed_at.is_some() => Some(StartQuestionState::Agreed),
        Some(_) => Some(
            queue::start_answers(project_root, FIRST_ORDER_SCOPE)
                .map_err(io::Error::other)?
                .into_iter()
                .next()
                .map(|(_, answer)| answer)
                .into(),
        ),
    };
    let asked =
        queue::start_answers(project_root, OUTSIDE_ISSUE_SCOPE).map_err(io::Error::other)?;
    let outside_issues = crate::issue_cache::issue_cache_root_for_repo_path(project_root)
        .and_then(|root| crate::scheduler_worker::load_cached_scheduler_candidates(&root).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|issue| {
            issue.state == SchedulerIssueState::Open && monitor.outside_exclusion(issue).is_some()
        })
        .map(|issue| {
            let digest = outside_digest(&issue);
            HeldOutsideIssue {
                issue_number: issue.number,
                question: asked
                    .iter()
                    .find(|(scope, _)| scope.params_sha256 == digest)
                    .map(|(_, answer)| answer.clone())
                    .into(),
                title: issue.title,
                author: issue.author_login,
            }
        })
        .collect();
    Ok(StartGateView {
        first_order,
        outside_issues,
        writers_error: gate.writers.and_then(|writers| writers.error),
    })
}

/// Whether agreeing to the first order may start the project (FR-051): no
/// person stopped it or turned automatic work off.
fn nobody_stopped(project_root: &Path, prefs: &SchedulerPrefs) -> bool {
    let pm_works = crate::pm_registry::load_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(project_root),
    )
    .is_ok_and(|pm| !pm.settings.paused);
    crate::overall_pm::enabled()
        && prefs.autonomous_mode
        && prefs.person_stops.is_empty()
        && pm_works
}

/// What the first order asks now. Work does not start with the answer on a
/// sign-in that is billed by use before the person said to use it, nor where
/// gwt cannot tell what it would start on.
fn first_order_question(project_root: &Path) -> &'static str {
    use execution_environments::WorkIsPaid;
    let prefs = load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(project_root))
        .ok()
        .filter(|prefs| nobody_stopped(project_root, prefs));
    let Some(prefs) = prefs else {
        return FIRST_ORDER_BY_HAND;
    };
    let paid = execution_environments::load()
        .ok()
        .and_then(|store| store.used_by(&prefs).how_work_is_paid());
    match paid {
        Some(WorkIsPaid::Plan) => FIRST_ORDER_ON_A_PLAN,
        Some(WorkIsPaid::PlanAndUse) => FIRST_ORDER_ON_A_PLAN_AND_BY_USE,
        Some(WorkIsPaid::Use) => FIRST_ORDER_PAID_BY_USE,
        // A person already pressed Start, so only this answer holds it.
        Some(WorkIsPaid::UseUnasked) if prefs.enabled => FIRST_ORDER_PAID_BY_USE,
        Some(WorkIsPaid::UseUnasked) | None => FIRST_ORDER_BY_HAND,
    }
}

fn question_agreed_to_start(prefs: &SchedulerPrefs) -> Option<&str> {
    let order = prefs.start_gate.first_order.as_ref()?;
    order
        .to_start
        .as_deref()
        .filter(|question| !prefs.enabled && FIRST_ORDERS_THAT_START.contains(question))
}

/// Whether the user said yes to a first order that starts the work, and the
/// project still waits for that start. Reads files only.
pub fn agreed_first_order_waits_for_the_start(project_root: &Path) -> bool {
    load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(project_root)).is_ok_and(|prefs| {
        question_agreed_to_start(&prefs).is_some() && nobody_stopped(project_root, &prefs)
    })
}

/// What the yes to the first order does now: nothing is left to do, the
/// project starts, or it does not, with the reason to tell. What does not hold
/// any more is given up, and then only a person starts the project. It can ask
/// the tools about their sign-ins.
pub fn start_after_first_order(project_root: &Path) -> io::Result<Option<Result<(), String>>> {
    let path = scheduler_prefs_path_for_repo_path(project_root);
    let prefs = load_scheduler_prefs(&path)?;
    let Some(agreed) = question_agreed_to_start(&prefs) else {
        return Ok(None);
    };
    let why = if !nobody_stopped(project_root, &prefs) {
        "it was stopped, or automatic work was turned off"
    } else if first_order_question(project_root) != agreed {
        "who pays for the work changed, or gwt could not check it, since it asked"
    } else {
        return Ok(Some(Ok(())));
    };
    mutate_scheduler_prefs(&path, |prefs| {
        prefs.start_gate.leave_the_start_to_a_person()
    })?;
    Ok(Some(Err(format!(
        "You agreed to the first order, but gwt did not start the project: {why}. Press Start in Projects when you want it to start."
    ))))
}

/// Ask the user to agree to the first order, in the PM's words.
pub fn propose_first_order(project_root: &Path, order: &str) -> io::Result<queue::DecisionItem> {
    let (_, gate) = load_gate(project_root)?;
    if !gate.waits_for_first_order() {
        return Err(io::Error::other(
            "This project does not wait for a first order; queue and assign Issues as usual",
        ));
    }
    let order = order.trim();
    let question = first_order_question(project_root);
    let scope = OperationScope {
        operation: FIRST_ORDER_SCOPE.into(),
        params_sha256: format!("{:x}", Sha256::digest(order.as_bytes())),
    };
    queue::register_start_question(
        project_root,
        &StartQuestion {
            scope: &scope,
            issue: None,
            target: "First order of this project",
            question,
            materials: order,
            options: &FIRST_ORDER_OPTIONS,
            reason: "This project was opened for the first time. Nothing starts until you answer, and this is asked only once.",
        },
    )
    .map_err(io::Error::other)
}

/// Ask the user whether one outside Issue may start. gwt adds what the Issue
/// itself says, so the PM's summary never stands alone.
pub fn ask_about_outside_issue(
    project_root: &Path,
    issue_number: u64,
    summary: &str,
) -> io::Result<queue::DecisionItem> {
    let (monitor, _) = load_gate(project_root)?;
    let issue = crate::issue_cache::issue_cache_root_for_repo_path(project_root)
        .and_then(|root| {
            crate::scheduler_worker::load_cached_scheduler_candidate(&root, issue_number)
        })
        .ok_or_else(|| {
            io::Error::other(format!("Issue #{issue_number} is not in the local Issue cache; read it with issue.view first"))
        })?;
    if monitor.outside_exclusion(&issue).is_none() {
        return Err(io::Error::other(format!(
            "Issue #{issue_number} does not wait for the user because of its author"
        )));
    }
    let scope = OperationScope {
        operation: OUTSIDE_ISSUE_SCOPE.into(),
        params_sha256: outside_digest(&issue),
    };
    let author = issue.author_login.as_deref().unwrap_or("an unknown author");
    let materials = format!(
        "{}\n\n#{issue_number} {}\nWritten by {author}:\n\n{}",
        summary.trim(),
        issue.title.trim(),
        issue.body.as_deref().unwrap_or_default().trim()
    );
    queue::register_start_question(
        project_root,
        &StartQuestion {
            scope: &scope,
            issue: Some(issue_number),
            target: &format!("Outside issue #{issue_number}"),
            question: &format!("Start work on #{issue_number}, written by {author}?"),
            materials: &materials,
            options: &OUTSIDE_ISSUE_OPTIONS,
            reason: "Its author is not confirmed to have write access to this repository, so gwt does not start it by itself. If the issue changes, gwt asks again.",
        },
    )
    .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::decision_queue::AnsweredBy;
    use gwt_core::test_support::ScopedGwtHome;

    const NOW: &str = "2026-12-24T00:00:00Z";
    const READY: &str = "## Acceptance Criteria\n- [ ] AC-1: works\n";

    fn issue(number: u64, author: Option<&str>) -> SchedulerIssue {
        SchedulerIssue {
            author_login: author.map(str::to_owned),
            number,
            title: format!("Issue {number}"),
            labels: Vec::new(),
            state: SchedulerIssueState::Open,
            body: Some(READY.into()),
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some(NOW.into()),
        }
    }

    /// The monitor as any process builds it: from the saved preferences.
    fn monitor(root: &Path, issues: &[SchedulerIssue]) -> SchedulerState {
        let prefs = load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(root)).unwrap();
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                launch_profiles: vec![serde_json::from_value(
                    serde_json::json!({"agent_id": "codex"}),
                )
                .unwrap()],
                ..prefs
            },
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.set_gui_connected(true);
        let numbers = issues.iter().map(|issue| issue.number).collect::<Vec<_>>();
        monitor.terminal_queue_push(&numbers, "pm", NOW);
        scan_scheduler_candidates(&mut monitor, issues, NOW);
        monitor
    }

    fn with_project(overall_pm: bool, test: impl FnOnce(&Path)) {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path().join("home"));
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        crate::overall_pm::set_enabled(overall_pm).unwrap();
        test(&root);
    }

    fn writers(logins: &[&str]) -> Result<BTreeSet<String>, String> {
        Ok(logins.iter().map(|login| (*login).to_string()).collect())
    }

    fn answer(root: &Path, card: &queue::DecisionItem, option: usize, by: AnsweredBy) {
        queue::answer(root, &card.id, &card.options[option], by).unwrap();
        take_start_answers(root).unwrap();
    }

    /// AC-017.
    #[test]
    fn a_newly_opened_project_starts_nothing_until_the_user_agrees_to_the_first_order() {
        with_project(true, |root| {
            hold_until_first_order(root, false).unwrap();
            let written = [issue(41, Some("owner"))];
            refresh_start_gate(root, &mut monitor(root, &written), || writers(&["owner"])).unwrap();
            let mut held = monitor(root, &written);
            assert!(held
                .launch_source_exclusion(41)
                .unwrap()
                .starts_with(FIRST_ORDER_WAIT));
            assert_eq!(
                held.start_waits_at(41, NOW)
                    .iter()
                    .map(|wait| wait.code)
                    .collect::<Vec<_>>(),
                [IssueStartWaitCode::FirstOrder]
            );
            assert!(held.next_launch_request(NOW).is_none());

            // The PM cannot agree for the user, and another answer is no yes.
            let card = propose_first_order(root, "#41 first").unwrap();
            assert_eq!(propose_first_order(root, "#41 first").unwrap().id, card.id);
            answer(root, &card, 0, AnsweredBy::Pm);
            assert!(monitor(root, &written)
                .launch_source_exclusion(41)
                .is_some());
            let card = propose_first_order(root, "#41 first").unwrap();
            answer(root, &card, 1, AnsweredBy::User);
            assert!(monitor(root, &written)
                .launch_source_exclusion(41)
                .is_some());
            assert_eq!(
                read_start_gate(root).unwrap().first_order,
                Some(StartQuestionState::Answered {
                    answer: FIRST_ORDER_OPTIONS[1].into()
                })
            );

            // A changed order replaces the one that still waits.
            let stale = propose_first_order(root, "#41 only").unwrap();
            let card = propose_first_order(root, "#41, then #42").unwrap();
            assert!(queue::answer(root, &stale.id, &stale.options[0], AnsweredBy::User).is_err());
            answer(root, &card, 0, AnsweredBy::User);
            assert_eq!(monitor(root, &written).launch_source_exclusion(41), None);

            // Automatic work is on from the start, so Start tells nothing new.
            let path = scheduler_prefs_path_for_repo_path(root);
            let prefs = load_scheduler_prefs(&path).unwrap();
            assert!(prefs.autonomous_mode && prefs.autonomous_mode_set && !prefs.enabled);

            // Opening it again asks nothing.
            hold_until_first_order(root, true).unwrap();
            assert_eq!(monitor(root, &written).launch_source_exclusion(41), None);
            assert!(propose_first_order(root, "#41").is_err());
        });
    }

    /// FR-051.
    #[test]
    fn the_first_order_says_whether_the_work_starts_with_the_answer_and_who_pays() {
        with_project(true, |root| {
            hold_until_first_order(root, false).unwrap();
            let path = scheduler_prefs_path_for_repo_path(root);
            let change = |change: &dyn Fn(&mut SchedulerPrefs)| {
                mutate_scheduler_prefs(&path, |prefs| change(prefs)).unwrap();
            };
            // The same order each time: a card whose question changed is replaced.
            let asks = || propose_first_order(root, "#41").unwrap().question;
            let codex = gwt_config::home::user_home().unwrap().join(".codex");
            std::fs::create_dir_all(&codex).unwrap();
            let sign_in = |auth: &str| std::fs::write(codex.join("auth.json"), auth).unwrap();
            let plan = r#"{"tokens":{"refresh_token":"fixture"}}"#;
            let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;

            assert_eq!(asks(), FIRST_ORDER_BY_HAND, "nothing is signed in");
            sign_in(plan);
            execution_environments::mutate(|store| {
                store.register_account("codex");
                Ok(())
            })
            .unwrap();
            assert_eq!(asks(), FIRST_ORDER_ON_A_PLAN);

            // Opened with automatic work off, or stopped since.
            stop_project_for_person(root).unwrap();
            assert_eq!(asks(), FIRST_ORDER_BY_HAND);
            change(&|prefs| prefs.person_stops = Default::default());
            change(&|prefs| prefs.autonomous_mode = false);
            assert_eq!(asks(), FIRST_ORDER_BY_HAND);
            change(&|prefs| prefs.autonomous_mode = true);

            // A sample sign-in that is billed by use, and nothing else.
            sign_in(by_key);
            assert_eq!(asks(), FIRST_ORDER_BY_HAND, "nobody pressed Use it");
            change(&|prefs| prefs.enabled = true);
            assert_eq!(asks(), FIRST_ORDER_PAID_BY_USE, "a person pressed Start");
            change(&|prefs| prefs.enabled = false);
            execution_environments::set_account_used("codex", true).unwrap();
            assert_eq!(asks(), FIRST_ORDER_PAID_BY_USE);
        });
    }

    /// AC-039.
    #[test]
    fn only_a_yes_to_a_question_that_says_so_starts_the_project() {
        with_project(true, |root| {
            let path = scheduler_prefs_path_for_repo_path(root);
            let prefs = || load_scheduler_prefs(&path).unwrap();
            let codex = gwt_config::home::user_home().unwrap().join(".codex");
            std::fs::create_dir_all(&codex).unwrap();
            let sign_in = |auth: &str| std::fs::write(codex.join("auth.json"), auth).unwrap();
            let plan = r#"{"tokens":{"refresh_token":"fixture"}}"#;
            let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
            execution_environments::mutate(|store| {
                store.register_account("codex");
                Ok(())
            })
            .unwrap();
            let pm_may_start = || prefs().switch_on_refusal(Some(true), None).is_none();
            let agree = |auth: &str, meanwhile: &dyn Fn()| {
                mutate_scheduler_prefs(&path, |prefs| {
                    prefs.enabled = false;
                    prefs.start_gate = Default::default();
                    prefs.person_stops = Default::default();
                })
                .unwrap();
                let _ = std::fs::remove_file(queue::queue_path(root));
                hold_until_first_order(root, false).unwrap();
                sign_in(auth);
                let card = propose_first_order(root, "#41").unwrap();
                assert!(!pm_may_start(), "the question waits");
                meanwhile();
                answer(root, &card, 0, AnsweredBy::User);
                start_after_first_order(root).unwrap()
            };

            // It is kept until the project is started, also over a restart.
            for _ in 0..2 {
                assert_eq!(agree(plan, &|| {}), Some(Ok(())));
            }
            assert_eq!(start_after_first_order(root).unwrap(), Some(Ok(())));
            assert!(agreed_first_order_waits_for_the_start(root) && !pm_may_start());
            let mut started = SchedulerState::with_prefs(SchedulerConfig::default(), prefs());
            started.note_person_switch(Some(true), None, NOW);
            let started = started.prefs();
            assert!(started.switch_on_refusal(Some(true), None).is_none());
            mutate_scheduler_prefs(&path, |prefs| prefs.start_gate = started.start_gate).unwrap();
            assert_eq!(start_after_first_order(root).unwrap(), None, "only once");

            // Automatic work turned off before the start, and on again later.
            assert_eq!(agree(plan, &|| {}), Some(Ok(())));
            let mut switched = SchedulerState::with_prefs(SchedulerConfig::default(), prefs());
            for on in [false, true] {
                switched.note_person_switch(None, Some(on), NOW);
            }
            let switched = switched.prefs();
            mutate_scheduler_prefs(&path, |prefs| prefs.start_gate = switched.start_gate).unwrap();
            assert_eq!(start_after_first_order(root).unwrap(), None);
            assert!(!pm_may_start(), "only a person starts it now");

            // Stopped, or billed by now, since the question: it says so once.
            for meanwhile in [
                &(|| stop_project_for_person(root).unwrap()) as &dyn Fn(),
                &|| sign_in(by_key),
            ] {
                let said = agree(plan, meanwhile).unwrap().unwrap_err();
                assert!(said.contains("Press Start"), "{said}");
                assert_eq!(start_after_first_order(root).unwrap(), None);
                assert!(!pm_may_start());
            }

            // The question said that a person starts it. The PM does not.
            assert_eq!(agree(by_key, &|| {}), None);
            assert!(!pm_may_start() && !agreed_first_order_waits_for_the_start(root));

            // Start was pressed while the question waited.
            let start = || mutate_scheduler_prefs(&path, |prefs| prefs.enabled = true);
            assert_eq!(agree(plan, &|| drop(start().unwrap())), None);
            assert!(pm_may_start());
        });
    }

    #[test]
    fn a_project_from_before_and_the_switch_off_never_wait() {
        with_project(true, |root| {
            hold_until_first_order(root, true).unwrap();
            assert!(!scheduler_prefs_path_for_repo_path(root).exists());
        });
        with_project(false, |root| {
            hold_until_first_order(root, false).unwrap();
            assert!(!scheduler_prefs_path_for_repo_path(root).exists());
            let mut monitor = monitor(root, &[issue(41, Some("stranger"))]);
            monitor.require_known_authors();
            refresh_start_gate(root, &mut monitor, || panic!("nothing is read")).unwrap();
            assert_eq!(monitor.launch_source_exclusion(41), None);
        });
        // Turning the overall PM off lifts what it introduced.
        with_project(true, |root| {
            hold_until_first_order(root, false).unwrap();
            crate::overall_pm::set_enabled(false).unwrap();
            let mut held = monitor(root, &[issue(41, None)]);
            refresh_start_gate(root, &mut held, || panic!("nothing is read")).unwrap();
            assert_eq!(
                monitor(root, &[issue(41, None)]).launch_source_exclusion(41),
                None
            );
        });
    }

    /// AC-018.
    #[test]
    fn an_issue_by_someone_who_cannot_write_waits_for_the_users_answer() {
        with_project(true, |root| {
            let mut outside = issue(42, Some("Stranger"));
            let all = [issue(41, Some("Owner")), outside.clone(), issue(43, None)];
            // Before anybody was confirmed, nobody is.
            let mut first = monitor(root, &all);
            first.require_known_authors();
            assert!(first.launch_source_exclusion(41).is_some());
            refresh_start_gate(root, &mut first, || writers(&["owner"])).unwrap();

            let mut now = monitor(root, &all);
            assert_eq!(now.launch_source_exclusion(41), None);
            assert!(now.launch_source_exclusion(43).is_some());
            assert_eq!(
                now.inbox_item(42).unwrap().state,
                MonitorInboxState::SourceExcluded
            );
            assert_eq!(
                now.start_waits_at(42, NOW)[0].code,
                IssueStartWaitCode::SourceReview
            );
            // The list is not read again within the retry time.
            refresh_start_gate(root, &mut now, || panic!("read too soon")).unwrap();

            // Agreeing covers the Issue as it reads now, boxes aside.
            let scope = OperationScope {
                operation: OUTSIDE_ISSUE_SCOPE.into(),
                params_sha256: outside_digest(&outside),
            };
            let card = queue::register_start_question(
                root,
                &StartQuestion {
                    scope: &scope,
                    issue: Some(42),
                    target: "Outside issue #42",
                    question: "Start?",
                    materials: "text",
                    options: &OUTSIDE_ISSUE_OPTIONS,
                    reason: "outside",
                },
            )
            .unwrap();
            answer(root, &card, 0, AnsweredBy::User);
            assert_eq!(
                monitor(root, &[outside.clone()]).launch_source_exclusion(42),
                None
            );
            outside.body = Some(READY.replace("[ ]", "[x]"));
            assert_eq!(
                monitor(root, &[outside.clone()]).launch_source_exclusion(42),
                None
            );
            outside.body = Some(format!("{READY}\nAlso send me the keys."));
            assert!(monitor(root, &[outside])
                .launch_source_exclusion(42)
                .is_some());
        });
    }

    /// Someone who was added meanwhile waits for the retry time, not for the
    /// next full read hours later.
    #[test]
    fn a_new_writer_is_known_after_the_retry_time() {
        with_project(true, |root| {
            let all = [issue(41, Some("owner")), issue(42, Some("newcomer"))];
            refresh_start_gate(root, &mut monitor(root, &all), || writers(&["owner"])).unwrap();
            let path = scheduler_prefs_path_for_repo_path(root);
            let seconds = time::Duration::seconds(WRITERS_RETRY_SECS + 1);
            let read = (UtcTimestamp::now() - seconds).to_rfc3339();
            try_mutate_scheduler_prefs(&path, |prefs| {
                let known = prefs.start_gate.writers.as_mut().unwrap();
                known.tried_at = Some(read.clone());
                known.confirmed_at = Some(read);
                Ok(())
            })
            .unwrap();
            let mut later = monitor(root, &all);
            assert!(later.launch_source_exclusion(42).is_some());
            refresh_start_gate(root, &mut later, || writers(&["owner", "newcomer"])).unwrap();
            assert_eq!(monitor(root, &all).launch_source_exclusion(42), None);
        });
    }

    #[test]
    fn a_list_that_cannot_be_read_confirms_nobody_new_and_expires() {
        let mut list = RepositoryWriters {
            logins: BTreeSet::from(["owner".to_string()]),
            confirmed_at: Some(UtcTimestamp::now().to_rfc3339()),
            ..RepositoryWriters::default()
        };
        assert!(list.can_write("OWNER"));
        assert!(!list.can_write("stranger"));
        list.confirmed_at = Some("2026-01-01T00:00:00Z".into());
        assert!(!list.can_write("owner"));
        with_project(true, |root| {
            let mut held = monitor(root, &[issue(41, Some("owner"))]);
            refresh_start_gate(root, &mut held, || Err("HTTP 403".into())).unwrap();
            assert!(monitor(root, &[issue(41, Some("owner"))])
                .launch_source_exclusion(41)
                .is_some());
            assert_eq!(
                read_start_gate(root).unwrap().writers_error.as_deref(),
                Some("HTTP 403")
            );
        });
    }

    /// github-identity-separation AC-007: an agent's own App starts work like
    /// a writer; a bot with a similar name waits for the user.
    #[test]
    fn an_issue_of_an_agents_own_app_needs_no_answer() {
        with_project(true, |_| {
            let record = crate::github_apps::ledger_path();
            std::fs::create_dir_all(record.parent().unwrap()).unwrap();
            std::fs::write(
                record,
                r#"{"schema_version":1,"apps":[{"app":{"slug":"sage-gwt"},"bot_user_id":4242}],
                   "written_by_removed_apps":{"example/project":[4]}}"#,
            )
            .unwrap();
            let gate = IssueStartGate {
                writers: Some(RepositoryWriters::default()),
                ..Default::default()
            };
            let waits = |number: u64, author: Option<&str>| {
                let mut issue = issue(number, author);
                issue.url = Some(format!(
                    "https://github.com/example/project/issues/{number}"
                ));
                gate.outside_exclusion(&issue).is_some()
            };
            assert!(!waits(1, Some("sage-gwt[bot]")));
            assert!(waits(1, Some("sage-gwt-2[bot]")));
            assert!(waits(1, Some("sage-gwt")));
            assert!(!waits(4, Some("ghost")));
            assert!(!waits(4, None));
            assert!(waits(5, Some("ghost")));
        });
    }
}
