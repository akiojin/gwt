//! Project-wide decision queue owned by gwtd (Issue #7742).
//!
//! The queue lives in the machine-local project store, never in a PM session:
//! a reassigned or stopped PM leaves every waiting decision and its count
//! untouched. Agents enter decisions through the typed registration below,
//! which is the only entrance for them; decisions the PM raised through its
//! reports are bridged in so no waiting decision is lost.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::{
    pm_authorization::OperationScope,
    pm_change::{self, Change, ChangeCard},
    pm_report::{self, PmReportKind, ReportStatus},
    timestamp::UtcTimestamp,
    user_rule::RuleProposal,
    GwtError, Result,
};

const SCHEMA_VERSION: u32 = 1;
/// How every notice of the queue begins, and the lines one can end with.
const NOTICE: &str = "[gwt decision queue] ";
const NOTICE_NOT_AN_ANSWER: &str = "That is no answer: nothing it asked about is allowed by it.";
const NOTICE_WITHDRAWN_END: &str =
    "Do not wait for it. If you still need an answer, register the decision that is open now.";
const NOTICE_REOPENED_END: &str = "It waits for the user again. Stop at a safe point, say on the Board what you already did because of it, and wait: the new answer comes here.";
const NOTICE_ANSWERED_END: &str = "Continue the work with this answer.";
/// Follows [`NOTICE_ANSWERED_END`] while the answer is written down nowhere.
const NOTICE_RECORD: &str = " Write it where later work looks, its Issue and the spec it changes, and then say where with `decision.record` (`id`, `place`).";
const MAX_TEXT_BYTES: usize = 16 * 1024;
/// How the PM is handed an answer: the person's own words, not a notice.
const ANSWER_TO_PM: &str = "Answer to \"";
const MAX_RECORD_BYTES: usize = 300;
const ONLY_THE_USER_ENDS_IT: &str =
    "this question is about a finding of an audit that the PM disputes; it waits for the user";
/// The target of a card that asks to keep or undo what the PM already did.
const RATIFICATION_TARGET_PREFIX: &str = "pm-operation:";
/// The target of a card that asks to allow one exact run.
const CONFIRMATION_TARGET_PREFIX: &str = "pm-confirm:";
/// The target of a card that asks the user to approve a rule.
const RULE_TARGET: &str = "user-rule";
/// The scope of a card that asks for a boost (boost FR-009).
pub const BOOST_OPERATION: &str = "boost.start";
/// How many runs a message to the PM names.
const NAMED_RUNS: usize = 20;
/// How many taken back cards a snapshot carries. `list` has them all.
const SHOWN_WITHDRAWN: usize = 20;
/// The latest answers a snapshot carries.
const SHOWN_ANSWERED: usize = 20;
/// The target of a card that asks whether a report may be sent in public.
pub const FEEDBACK_TARGET_PREFIX: &str = "feedback:";
/// What gwt asked, until v9.187.0, about a report it had written itself and not
/// sent. Nobody has to decide that; `sync_pm_report_decisions` takes back what
/// still waits.
const WITHHELD_REPORT_QUESTION: &str =
    "A gwt feedback report was withheld instead of sent. What should happen to it?";
/// The days after which the PM is told that a question about the work still
/// waits. After the last one it is not told again.
const OLD_AFTER_DAYS: [i64; 2] = [3, 10];
const DAY_SECS: i64 = 24 * 60 * 60;
/// How often in a row an asker writes a question again because it lacks its
/// reason or effects. One that never reaches the user is worse than that.
const SENT_BACK_AT_MOST: u32 = 2;
/// The target of a card that settles a finding of an audit the PM disputes.
pub const AUDIT_TARGET_PREFIX: &str = "pm-audit:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Product,
    Scope,
    Technical,
    Process,
    /// A decision the PM raised to the user through a report. Bridged in by
    /// [`sync_pm_report_decisions`]; agents cannot register it.
    PmDecision,
}

impl DecisionKind {
    /// Kinds an agent may register.
    pub fn parse_registrable(value: &str) -> Option<Self> {
        match value {
            "product" => Some(Self::Product),
            "scope" => Some(Self::Scope),
            "technical" => Some(Self::Technical),
            "process" => Some(Self::Process),
            _ => None,
        }
    }

    /// Only product and scope decisions reach the user; the PM closes the rest.
    pub fn reaches_user(self) -> bool {
        matches!(self, Self::Product | Self::Scope | Self::PmDecision)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionStatus {
    Open,
    Answered,
    /// Bundled into another decision; its waiters resume with that answer.
    Merged,
    /// What it asked about is gone; see [`Withdrawal`].
    Withdrawn,
}

/// What a decision rested on and that no longer is. Only that takes a card
/// back; a question that still stands is the user's to answer (FR-025).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GonePremise {
    PrMerged,
    PrClosed,
    IssueClosed,
    /// Another decision or report asks it now.
    Replaced,
    /// The time it was about has passed.
    Expired,
    /// The PM report behind a bridged decision was resolved or superseded.
    /// Only gwt records this one.
    ReportClosed,
}

impl GonePremise {
    pub const NAMES: &'static str = "pr_merged, pr_closed, issue_closed, replaced or expired";

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pr_merged" => Some(Self::PrMerged),
            "pr_closed" => Some(Self::PrClosed),
            "issue_closed" => Some(Self::IssueClosed),
            "replaced" => Some(Self::Replaced),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::PrMerged => "the pull request was merged",
            Self::PrClosed => "the pull request was closed",
            Self::IssueClosed => "the Issue was closed",
            Self::Replaced => "a newer decision replaced it",
            Self::Expired => "its time has passed",
            Self::ReportClosed => "the PM report it came from is closed",
        }
    }
}

/// Neither an answer nor "decide later": the record of a card taken back. The
/// card itself stays as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withdrawal {
    pub gone: GonePremise,
    /// The PR, Issue, decision or date that is gone.
    pub subject: String,
    pub reason: String,
    pub withdrawn_at: UtcTimestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnsweredBy {
    /// The user, through gwt's own GUI answer path.
    User,
    Pm,
    /// A `decision.answer` CLI call outside any agent session. Shells can drop
    /// the session variable, so this is never taken as the user's consent
    /// (Issue #8083); it still settles ordinary decisions.
    Cli,
}

/// Who resumes when the decision is answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Waiter {
    Session {
        session_id: String,
    },
    /// Whichever PM is registered when the answer is delivered.
    Pm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionAnswer {
    pub text: String,
    pub by: AnsweredBy,
    pub answered_at: UtcTimestamp,
}

/// Where an answer was written down, so that whoever works later finds it in
/// the Issue or the spec and not only here (multi-agent-discussion-mode FR-055).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerRecord {
    #[serde(flatten)]
    pub outcome: RecordOutcome,
    pub recorded_at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordOutcome {
    /// The Issue, spec or page that says it now.
    Place(String),
    /// Why there is nothing to write.
    Unneeded(String),
}

/// How a card ended before the user opened it again (FR-028, FR-029). Nothing
/// that was said is lost: the card only waits once more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierEnd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<DecisionAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawal: Option<Withdrawal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<AnswerRecord>,
    pub reopened_at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub waiter: Waiter,
    #[serde(default)]
    pub delivered_at: Option<UtcTimestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionItem {
    pub id: String,
    #[serde(default)]
    pub issue: Option<u64>,
    pub kind: DecisionKind,
    pub target: String,
    pub question: String,
    pub materials: String,
    #[serde(default)]
    pub options: Vec<String>,
    /// What choosing each option changes, in the order of `options`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub option_effects: Vec<String>,
    #[serde(default)]
    pub recommendation: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// What speaks against the recommendation, and what nobody knows yet, in
    /// the asker's words. Absent on gwt's own cards and on older ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknowns: Option<String>,
    #[serde(default)]
    pub impact: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub detail_text: Option<String>,
    #[serde(default)]
    pub source_report_id: Option<String>,
    #[serde(default)]
    pub waiters: Vec<Waiter>,
    pub status: DecisionStatus,
    #[serde(default)]
    pub answer: Option<DecisionAnswer>,
    /// Set when an answer arrives that belongs in the Issue or the spec.
    /// Absent on answers from before gwt asked for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_record: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<AnswerRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawal: Option<Withdrawal>,
    /// The ends the user took back, the oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<EarlierEnd>,
    #[serde(default)]
    pub merged_into: Option<String>,
    /// Set by "decide later": deferred decisions keep waiting at the tail.
    #[serde(default)]
    pub deferred_seq: Option<u64>,
    pub created_at: UtcTimestamp,
    #[serde(default)]
    pub deliveries: Vec<Delivery>,
    /// The exact PM operation the user is asked to allow (Issue #7518). Only
    /// [`register_operation_confirmation`] writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirms: Option<OperationScope>,
    /// What a PM operation changed or would change, in plain words (FR-033).
    /// Absent on every other card and on the ones from before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<ChangeCard>,
    /// The rule the user is asked to approve (pm-agent FR-3431-R9). Only
    /// [`register_rule_proposal`] writes it, and only the user answers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleProposal>,
    /// The user said, after answering, that this need not have been asked
    /// (pm-evaluation-and-audit FR-005). The answer stands as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needless_at: Option<UtcTimestamp>,
    /// How long an old question about the work waits (FR-036). Said when the
    /// queue is read, never stored.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub asked_days_ago: Option<i64>,
}

impl DecisionItem {
    /// The keep-or-undo card of something the Project Manager already did.
    pub fn is_pm_change(&self) -> bool {
        self.target.starts_with(RATIFICATION_TARGET_PREFIX)
    }

    /// Only the user ends it: the PM is one of the two sides.
    fn is_about_an_audit(&self) -> bool {
        self.target.starts_with(AUDIT_TARGET_PREFIX)
    }

    /// A boost spends what is the user's, so only they answer it.
    pub fn asks_for_a_boost(&self) -> bool {
        self.confirms
            .as_ref()
            .is_some_and(|scope| scope.operation == BOOST_OPERATION)
    }

    /// Whether the user themselves chose the first option.
    pub fn user_agreed(&self) -> bool {
        self.status == DecisionStatus::Answered
            && self
                .answer
                .as_ref()
                .is_some_and(|answer| answer.by == AnsweredBy::User)
            && self.picked_option().is_some()
            && self.picked_option() == self.options.first().map(String::as_str)
    }

    /// A question about the work, asked of the user by the Project Manager or
    /// an agent. gwt's own cards ask for one step and are none.
    pub fn asks_the_user_about_the_work(&self) -> bool {
        self.answer_belongs_in_a_record()
    }

    pub fn can_be_needless(&self) -> bool {
        self.status == DecisionStatus::Answered
            && self.answer_belongs_in_a_record()
            && self
                .answer
                .as_ref()
                .is_some_and(|answer| answer.by == AnsweredBy::User)
    }

    /// Whether the Project Manager itself asked it.
    pub fn is_the_pms_own(&self) -> bool {
        self.source_report_id.is_some() || self.waiters.first() == Some(&Waiter::Pm)
    }

    /// The option the answer picked.
    pub fn picked_option(&self) -> Option<&str> {
        let picked = self.option_in(&self.answer.as_ref()?.text)?;
        self.options.get(picked).map(String::as_str)
    }

    /// Which option these words pick. The screens send a pressed option with
    /// its number in front ("1. Start"), a shell sends it bare.
    pub fn option_in(&self, text: &str) -> Option<usize> {
        self.options.iter().enumerate().position(|(index, option)| {
            text == option.as_str()
                || text
                    .strip_prefix(&format!("{}. ", index + 1))
                    .is_some_and(|rest| rest == option.as_str())
        })
    }

    fn withdraw(&mut self, gone: GonePremise, subject: String, reason: String) {
        self.status = DecisionStatus::Withdrawn;
        self.withdrawal = Some(Withdrawal {
            gone,
            subject,
            reason,
            withdrawn_at: UtcTimestamp::now(),
        });
    }

    /// Everything that waits gets how it ended.
    fn tell_waiters(&mut self) {
        self.deliveries = self
            .waiters
            .iter()
            .cloned()
            .map(|waiter| Delivery {
                waiter,
                delivered_at: None,
            })
            .collect();
    }

    /// Tell only the sessions that wait here. The PM's own act took this card
    /// back, so the PM needs no message about it.
    fn tell_waiting_sessions(&mut self) {
        self.tell_waiters();
        self.deliveries
            .retain(|delivery| delivery.waiter != Waiter::Pm);
    }

    /// Whoever ended the card needs no message about it.
    fn tell_others(&mut self, by: AnsweredBy) {
        if by == AnsweredBy::Pm {
            self.tell_waiting_sessions();
        } else {
            self.tell_waiters();
        }
    }

    fn waits_for_user(&self) -> bool {
        self.status == DecisionStatus::Open && self.kind.reaches_user()
    }

    /// Since when it waits this time.
    fn waiting_since(&self) -> UtcTimestamp {
        self.earlier
            .last()
            .map_or(self.created_at, |end| end.reopened_at)
    }

    /// How many days it waits, once it is a question about the work and old.
    /// An approval, a rule or a finding of an audit never gets old: gwt can
    /// not tell that it stopped to matter.
    fn old_for_days(&self, now: UtcTimestamp) -> Option<i64> {
        let days = now.whole_seconds_since(self.waiting_since()) / DAY_SECS;
        (self.status == DecisionStatus::Open
            && self.asks_the_user_about_the_work()
            && days >= OLD_AFTER_DAYS[0])
            .then_some(days)
    }

    /// Names the news for the PM that this question got old, once for each of
    /// [`OLD_AFTER_DAYS`]. One that the user took up again is theirs to decide,
    /// whatever its age.
    pub fn got_old(&self, now: UtcTimestamp) -> Option<String> {
        let days = self.old_for_days(now)?;
        let times = OLD_AFTER_DAYS
            .iter()
            .filter(|after| days >= **after)
            .count();
        self.earlier
            .iter()
            .all(|end| end.withdrawal.is_none())
            .then(|| format!("{}:{times}", self.id))
    }

    /// Why gwt takes this card back by itself. It never does so to a question
    /// that offers a choice, and to none that allows a step.
    fn needs_nobody(&self, now: UtcTimestamp) -> Option<&'static str> {
        if self.target.starts_with(FEEDBACK_TARGET_PREFIX)
            && self.question == WITHHELD_REPORT_QUESTION
        {
            return Some("gwt had written this report itself and sent nothing, so there is nothing to decide. It stays in Report a gwt bug, under History.");
        }
        (self.source_report_id.is_some()
            && self.options.is_empty()
            && self.old_for_days(now).is_some())
        .then_some("The PM said this in a report days ago, and it offers nothing to choose. It stays among the PM's reports.")
    }

    fn with_its_age(mut self, now: UtcTimestamp) -> Self {
        self.asked_days_ago = self.old_for_days(now);
        self
    }

    /// Which news of this card a delivery carries. Every end and every
    /// reopening is news of its own, so none is taken for one already told.
    fn news(&self) -> usize {
        self.earlier.len() * 2 + usize::from(self.status != DecisionStatus::Open)
    }

    /// An answer about what the product should be is written down. One that
    /// only lets gwt or the PM do a step, or keeps what the PM did, is not.
    fn answer_belongs_in_a_record(&self) -> bool {
        self.kind.reaches_user()
            && self.confirms.is_none()
            && self.rule.is_none()
            && !self.target.starts_with(FEEDBACK_TARGET_PREFIX)
            && !self.target.starts_with(RATIFICATION_TARGET_PREFIX)
            && !self.is_about_an_audit()
    }

    /// Answered, and nobody said yet where that stands.
    pub fn waits_for_record(&self) -> bool {
        self.status == DecisionStatus::Answered && self.needs_record && self.record.is_none()
    }

    /// The user's own answer, unless gwt or the PM acts on it once and for
    /// all: an approval, a yes to starting work, or a report sent in public.
    fn answer_can_be_taken_back(&self) -> bool {
        self.status == DecisionStatus::Answered
            && self.kind.reaches_user()
            && self.confirms.is_none()
            && self.rule.is_none()
            && !self.target.starts_with(FEEDBACK_TARGET_PREFIX)
            && self
                .answer
                .as_ref()
                .is_some_and(|answer| answer.by != AnsweredBy::Pm)
    }
}

/// What an agent submits. Every field the kind needs must be present.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registration {
    pub issue: Option<u64>,
    pub kind: Option<String>,
    pub target: Option<String>,
    pub question: Option<String>,
    pub materials: Option<String>,
    pub options: Vec<String>,
    pub option_effects: Vec<String>,
    pub recommendation: Option<String>,
    pub reason: Option<String>,
    /// Required on what reaches the user, "None found" included: a card that
    /// only argues for its recommendation hides that nobody looked (FR-031).
    pub against: Option<String>,
    pub unknowns: Option<String>,
    pub session_id: Option<String>,
    /// The registered PM asks. Its question may belong to no Issue, and the
    /// answer goes to whichever PM is registered by then (Issue #9174).
    pub from_pm: bool,
    /// Give it back when the user could not tell why it is asked or what each
    /// option does (FR-037).
    pub ask_for_the_whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegisterOutcome {
    /// `false` when an open decision with the same issue, kind and target
    /// already existed: that one is returned and the caller waits on it.
    pub created: bool,
    pub item: DecisionItem,
}

/// The one projection every surface reads: header, status bar and the
/// waiting-decisions screen all take `waiting_count` from here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub waiting_count: usize,
    pub items: Vec<DecisionItem>,
    /// The latest cards that were taken back, the newest first, so that the
    /// user can see when and why one is gone. They are not waiting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withdrawn: Vec<DecisionItem>,
    /// The latest answers, the newest first: what was asked and what was said.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answered: Vec<AnsweredDecision>,
    /// How many answers there are to read, of which `answered` has the newest.
    #[serde(default)]
    pub answered_count: usize,
    /// How many of all answers nobody has written down yet.
    #[serde(default)]
    pub unrecorded_count: usize,
}

/// Which answers to read back: the newest `limit` that hold every word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerSearch {
    #[serde(default)]
    pub words: String,
    #[serde(default = "shown_answered")]
    pub limit: usize,
}

fn shown_answered() -> usize {
    SHOWN_ANSWERED
}

impl Default for AnswerSearch {
    fn default() -> Self {
        Self {
            words: String::new(),
            limit: SHOWN_ANSWERED,
        }
    }
}

impl AnswerSearch {
    fn finds(&self, item: &DecisionItem, said: &DecisionAnswer) -> bool {
        let issue = item.issue.map(|number| format!("#{number}"));
        let text = format!("{}\n{}", item.question, said.text).to_lowercase();
        self.words
            .split_whitespace()
            .all(|word| text.contains(&word.to_lowercase()) || issue.as_deref() == Some(word))
    }
}

/// One answered card as the user reads it back. The waiting card's materials
/// and options stay in the queue; a list of answers does not need them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsweredDecision {
    pub id: String,
    pub issue: Option<u64>,
    pub question: String,
    pub answer: DecisionAnswer,
    /// Whether someone still has to write it down.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits_for_record: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<AnswerRecord>,
    /// Whether [`reopen`] still takes this answer back.
    #[serde(default)]
    pub can_take_back: bool,
    /// Whether the user can say that it need not have been asked, and did.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_be_needless: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needless: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDelivery {
    pub decision_id: String,
    pub waiter: Waiter,
    /// Tells this news of the card from an earlier or a later one.
    pub news: usize,
    pub message: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct QueueFile {
    schema_version: u32,
    #[serde(default)]
    next_seq: u64,
    #[serde(default)]
    items: Vec<DecisionItem>,
    /// By session, the questions it got back in a row.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sent_back: BTreeMap<String, SentBack>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SentBack {
    times: u32,
    at: UtcTimestamp,
}

pub fn queue_path(repo_path: &Path) -> PathBuf {
    queue_path_in(&crate::paths::gwt_project_dir_for_repo_path(repo_path))
}

fn queue_path_in(project_dir: &Path) -> PathBuf {
    project_dir.join("project-state/decision-queue.json")
}

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(GwtError::Config(message.into()))
}

fn read_queue(path: &Path) -> Result<QueueFile> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(QueueFile {
                schema_version: SCHEMA_VERSION,
                ..Default::default()
            })
        }
        Err(error) => return Err(error.into()),
    };
    let queue: QueueFile = serde_json::from_slice(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("decision queue {} is unreadable: {error}", path.display()),
        )
    })?;
    if queue.schema_version != SCHEMA_VERSION {
        return invalid(format!(
            "decision queue schema {} is not supported by this binary",
            queue.schema_version
        ));
    }
    Ok(queue)
}

/// Run one read-modify-write under the queue's exclusive lock. The file is
/// rewritten only when `change` reports a modification.
fn update<T>(
    repo_path: &Path,
    change: impl FnOnce(&mut QueueFile) -> Result<(T, bool)>,
) -> Result<T> {
    let path = queue_path(repo_path);
    let parent = path.parent().expect("decision queue has a parent");
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(parent.join("decision-queue.lock"))?;
    lock.lock_exclusive()?;
    let mut queue = read_queue(&path)?;
    let (value, changed) = change(&mut queue)?;
    if changed {
        let bytes = serde_json::to_vec_pretty(&queue)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        crate::atomic_file::write_atomic(&path, &bytes)?;
    }
    Ok(value)
}

fn required_text(name: &str, value: Option<&str>, missing: &mut Vec<String>) -> Result<String> {
    let text = value.map(str::trim).unwrap_or_default();
    if text.is_empty() {
        missing.push(name.to_string());
    }
    if text.len() > MAX_TEXT_BYTES {
        return invalid(format!("decision {name} must not exceed 16 KiB"));
    }
    Ok(text.to_string())
}

fn optional_text(name: &str, value: Option<&str>) -> Result<Option<String>> {
    let text = value.map(str::trim).filter(|text| !text.is_empty());
    if text.is_some_and(|text| text.len() > MAX_TEXT_BYTES) {
        return invalid(format!("decision {name} must not exceed 16 KiB"));
    }
    Ok(text.map(str::to_owned))
}

fn target_key(target: &str) -> String {
    target
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn add_waiter(item: &mut DecisionItem, waiter: Waiter) -> bool {
    if item.waiters.contains(&waiter) {
        return false;
    }
    item.waiters.push(waiter);
    true
}

fn new_item(
    kind: DecisionKind,
    target: String,
    question: String,
    materials: String,
) -> DecisionItem {
    DecisionItem {
        id: uuid::Uuid::new_v4().to_string(),
        issue: None,
        kind,
        target,
        question,
        materials,
        options: Vec::new(),
        option_effects: Vec::new(),
        recommendation: None,
        reason: None,
        against: None,
        unknowns: None,
        impact: None,
        owner: None,
        detail_text: None,
        source_report_id: None,
        waiters: Vec::new(),
        status: DecisionStatus::Open,
        answer: None,
        needs_record: false,
        record: None,
        withdrawal: None,
        earlier: Vec::new(),
        merged_into: None,
        needless_at: None,
        deferred_seq: None,
        created_at: UtcTimestamp::now(),
        deliveries: Vec::new(),
        confirms: None,
        changed: None,
        rule: None,
        asked_days_ago: None,
    }
}

/// Register a decision. A registration missing any field its kind needs is
/// refused; an open decision with the same issue, kind and target is returned
/// instead of a second one, with the caller attached to it.
pub fn register(repo_path: &Path, input: &Registration) -> Result<RegisterOutcome> {
    let mut missing = Vec::new();
    let issue = input.issue.filter(|number| *number > 0);
    if issue.is_none() && !input.from_pm {
        missing.push("issue".to_string());
    }
    let kind = match input.kind.as_deref().map(str::trim) {
        None | Some("") => {
            missing.push("kind".to_string());
            None
        }
        Some(value) => match DecisionKind::parse_registrable(value) {
            Some(kind) => Some(kind),
            None => {
                return invalid(format!(
                "decision kind `{value}` is not registrable; use product, scope, technical or process"
            ))
            }
        },
    };
    let target = required_text("target", input.target.as_deref(), &mut missing)?;
    let question = required_text("question", input.question.as_deref(), &mut missing)?;
    let materials = required_text("materials", input.materials.as_deref(), &mut missing)?;
    let session_id = required_text("session_id", input.session_id.as_deref(), &mut missing)?;
    let recommendation = optional_text("recommendation", input.recommendation.as_deref())?;
    let reason = optional_text("reason", input.reason.as_deref())?;
    let against = optional_text("against", input.against.as_deref())?;
    let unknowns = optional_text("unknowns", input.unknowns.as_deref())?;
    let mut options = Vec::new();
    for option in &input.options {
        if let Some(option) = optional_text("option", Some(option))? {
            options.push(option);
        }
    }
    let mut option_effects = Vec::new();
    for effect in &input.option_effects {
        option_effects.extend(optional_text("option effect", Some(effect))?);
    }
    if !option_effects.is_empty() && option_effects.len() != options.len() {
        return invalid(
            "decision option_effects must say what each option changes, one line per option",
        );
    }
    if kind.is_some_and(DecisionKind::reaches_user) {
        // The user decides from the card alone, so it must carry the choices.
        if options.len() < 2 {
            missing.push("options (at least two)".to_string());
        }
        if recommendation.is_none() {
            missing.push("recommendation".to_string());
        }
        for (name, says, text) in [
            (
                "against",
                "what speaks against the recommendation",
                &against,
            ),
            ("unknowns", "what is not known yet", &unknowns),
        ] {
            if text.is_none() {
                missing.push(format!(
                    "{name} ({says}; when you looked and found nothing, say so)"
                ));
            }
        }
    }
    // Without these the user reads a question and cannot tell what it is about.
    let mut thin = Vec::new();
    if input.ask_for_the_whole && kind.is_some_and(DecisionKind::reaches_user) {
        if reason.is_none() {
            thin.push(
                "reason (why it has to be decided now, and what waits until it is)".to_string(),
            );
        }
        if option_effects.is_empty() {
            thin.push(
                "option_effects (what choosing each option changes, one line per option)"
                    .to_string(),
            );
        }
    }
    if !missing.is_empty() {
        missing.append(&mut thin);
        return invalid(format!(
            "decision registration is missing required fields: {}",
            missing.join(", ")
        ));
    }
    let asker = session_id.clone();
    let kind = kind.expect("validated");
    let waiter = if input.from_pm {
        Waiter::Pm
    } else {
        Waiter::Session { session_id }
    };
    let registered = update(repo_path, |queue| {
        let key = target_key(&target);
        if let Some(existing) = queue.items.iter_mut().find(|item| {
            item.status == DecisionStatus::Open
                && item.issue == issue
                && item.kind == kind
                && target_key(&item.target) == key
        }) {
            let changed = add_waiter(existing, waiter);
            return Ok((
                Ok(RegisterOutcome {
                    created: false,
                    item: existing.clone(),
                }),
                changed,
            ));
        }
        let times = queue.sent_back.get(&asker).map_or(0, |back| back.times);
        if thin.is_empty() || times >= SENT_BACK_AT_MOST {
            queue.sent_back.remove(&asker);
        } else {
            let now = UtcTimestamp::now();
            queue
                .sent_back
                .retain(|_, back| now.whole_seconds_since(back.at) < DAY_SECS);
            let times = times + 1;
            queue.sent_back.insert(asker, SentBack { times, at: now });
            return Ok((Err(thin), true));
        }
        let mut item = new_item(kind, target, question, materials);
        item.issue = issue;
        item.options = options;
        item.option_effects = option_effects;
        item.recommendation = recommendation;
        item.reason = reason;
        item.against = against;
        item.unknowns = unknowns;
        item.waiters.push(waiter);
        queue.items.push(item.clone());
        Ok((
            Ok(RegisterOutcome {
                created: true,
                item,
            }),
            true,
        ))
    })?;
    registered.or_else(|thin| {
        invalid(format!(
            "the user could not tell from this question what it is about, so it was not asked yet. Register it again with: {}. Write what they see on the screen, not names from the code",
            thin.join(", ")
        ))
    })
}

/// Options of the keep-or-undo card a PM operation leaves (Issue #8083).
pub const PM_RATIFICATION_OPTIONS: [&str; 2] = [
    "Keep — ratify what the PM did",
    "Undo — the PM rolls the change back",
];

/// A decision gwtd raises for the user on its own behalf (Issue #8083):
/// something that would otherwise stop work waits here instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerDecision<'a> {
    pub target: &'a str,
    pub question: &'a str,
    pub materials: &'a str,
    pub options: &'a [&'a str],
    pub reason: &'a str,
}

/// Register an [`OwnerDecision`] answered by the user and delivered to the
/// registered PM. An open card with the same target is reused; with
/// `append` its materials gain the new entry (newest last, oldest dropped
/// past 16 KiB), otherwise they are left as they are.
pub fn register_owner_decision(
    repo_path: &Path,
    decision: &OwnerDecision<'_>,
    append: bool,
) -> Result<DecisionItem> {
    raise_owner_decision(repo_path, decision, append, None)
}

/// `change` is the run a keep-or-undo card gains, with its operation.
fn raise_owner_decision(
    repo_path: &Path,
    decision: &OwnerDecision<'_>,
    append: bool,
    change: Option<(&str, Change)>,
) -> Result<DecisionItem> {
    let target = decision.target.trim();
    let materials = decision.materials.trim();
    if target.is_empty() || decision.question.trim().is_empty() || materials.is_empty() {
        return invalid("an owner decision requires a target, question and materials");
    }
    if decision.options.len() < 2 {
        return invalid("an owner decision requires at least two options");
    }
    update(repo_path, |queue| {
        let key = target_key(target);
        if let Some(existing) = queue.items.iter_mut().find(|item| {
            item.status == DecisionStatus::Open
                && item.kind == DecisionKind::PmDecision
                && target_key(&item.target) == key
        }) {
            if !append {
                return Ok((existing.clone(), false));
            }
            if let Some((operation, change)) = change {
                // Each line of the text is one run, so the ones from before
                // gwt kept the values are counted and stay readable there.
                let older = existing.materials.lines().count();
                existing
                    .changed
                    .get_or_insert_with(|| ChangeCard::new(operation, older))
                    .add(change);
                existing.question = decision.question.trim().to_string();
            }
            existing.materials = keep_tail(format!("{}\n{materials}", existing.materials));
            return Ok((existing.clone(), true));
        }
        let mut item = new_item(
            DecisionKind::PmDecision,
            target.to_string(),
            decision.question.trim().to_string(),
            keep_tail(materials.to_string()),
        );
        item.options = decision
            .options
            .iter()
            .map(|option| (*option).to_owned())
            .collect();
        // Between an audit and the PM gwt takes no side.
        item.recommendation = (!item.is_about_an_audit()).then(|| decision.options[0].to_string());
        item.reason = Some(decision.reason.to_string());
        item.changed = change.map(|(operation, change)| {
            let mut card = ChangeCard::new(operation, 0);
            card.add(change);
            card
        });
        item.waiters.push(Waiter::Pm);
        queue.items.push(item.clone());
        Ok((item, true))
    })
}

/// The newest decision for `target`, following bundling to its answer.
pub fn latest_for_target(repo_path: &Path, target: &str) -> Result<Option<DecisionItem>> {
    let queue = read_queue(&queue_path(repo_path))?;
    let key = target_key(target);
    let Some(item) = queue
        .items
        .iter()
        .rev()
        .find(|item| target_key(&item.target) == key)
    else {
        return Ok(None);
    };
    Ok(Some(queue.items[resolve_merged(&queue, &item.id)?].clone()))
}

/// Leave an autonomous PM operation for the user to keep or undo afterwards.
///
/// The PM ran the operation without stopping for permission; this card is
/// where the user decides on it later. One open card per operation kind
/// collects every run, and the answer reaches whichever PM is registered.
/// `entry` is the exact record of the run in one line, `change` the same for
/// the person who reads the card.
pub fn register_pm_ratification(
    repo_path: &Path,
    operation: &str,
    entry: &str,
    change: Change,
) -> Result<DecisionItem> {
    let operation = operation.trim();
    if operation.is_empty() {
        return invalid("PM ratification requires an operation");
    }
    let question = pm_change::words(operation).map_or_else(
        || format!("Keep or undo the PM's `{operation}` changes?"),
        |words| format!("The PM {}. Keep or undo it?", words.done),
    );
    raise_owner_decision(
        repo_path,
        &OwnerDecision {
            target: &format!("{RATIFICATION_TARGET_PREFIX}{operation}"),
            question: &question,
            materials: entry,
            options: &PM_RATIFICATION_OPTIONS,
            reason: "The PM already ran this without waiting; CI, branch protection and ownership gates still applied.",
        },
        true,
        Some((operation, change)),
    )
}

/// Options of the card that asks the user to allow one exact PM operation.
/// Only [`APPROVE_OPERATION`] is consent; any other answer leaves it unrun.
pub const OPERATION_CONFIRMATION_OPTIONS: [&str; 2] = [APPROVE_OPERATION, DECLINE_OPERATION];
pub const APPROVE_OPERATION: &str = "Approve — run it once";
pub const DECLINE_OPERATION: &str = "Decline — do not run it";

/// An approval is for the state the user just looked at, not a standing grant.
const CONFIRMATION_VALID_HOURS: i64 = 24;

/// Where one exact operation stands with the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationConfirmation {
    /// Nobody has asked, or the last answer is no longer usable.
    None,
    Waiting(String),
    Approved(String),
    Declined(String),
}

fn confirmation_target(scope: &OperationScope) -> String {
    let digest: String = scope.params_sha256.chars().take(12).collect();
    format!("{CONFIRMATION_TARGET_PREFIX}{}:{digest}", scope.operation)
}

/// Read the user's own answer to one exact operation.
///
/// Consent is only the approve option, chosen by [`AnsweredBy::User`] through
/// gwt's own screen on a card gwt wrote for this scope. An answer recorded by
/// the PM, by a CLI call, in free text, on a bundled card or more than a day
/// ago never authorizes anything.
pub fn operation_confirmation(
    repo_path: &Path,
    scope: &OperationScope,
) -> Result<OperationConfirmation> {
    let queue = read_queue(&queue_path(repo_path))?;
    let Some(item) = queue
        .items
        .iter()
        .rev()
        .find(|item| item.confirms.as_ref() == Some(scope))
    else {
        return Ok(OperationConfirmation::None);
    };
    let id = item.id.clone();
    let answer = match (item.status, &item.answer) {
        (DecisionStatus::Open, _) => return Ok(OperationConfirmation::Waiting(id)),
        (DecisionStatus::Answered, Some(answer)) => answer,
        _ => return Ok(OperationConfirmation::None),
    };
    let age = UtcTimestamp::now().timestamp() - answer.answered_at.timestamp();
    if !(0..CONFIRMATION_VALID_HOURS * 3600).contains(&age) {
        return Ok(OperationConfirmation::None);
    }
    Ok(match (answer.by, item.picked_option()) {
        (AnsweredBy::User, Some(APPROVE_OPERATION)) => OperationConfirmation::Approved(id),
        _ => OperationConfirmation::Declined(id),
    })
}

/// Ask the user to allow one exact operation. An open card for the same scope
/// is reused, so a repeated call never stacks a second one.
///
/// `materials` is the exact text of what is allowed. `changed` says the same
/// in plain words; one that cannot hold every value is left out.
pub fn register_operation_confirmation(
    repo_path: &Path,
    scope: &OperationScope,
    materials: &str,
    reason: &str,
    changed: Option<ChangeCard>,
) -> Result<DecisionItem> {
    let materials = materials.trim();
    // Refused, not trimmed: the user must see every part of what they allow.
    if materials.is_empty() || materials.len() > MAX_TEXT_BYTES {
        return invalid("an operation confirmation requires 1 byte to 16 KiB of materials");
    }
    update(repo_path, |queue| {
        if let Some(existing) = queue.items.iter().find(|item| {
            item.status == DecisionStatus::Open && item.confirms.as_ref() == Some(scope)
        }) {
            return Ok((existing.clone(), false));
        }
        let mut item = new_item(
            DecisionKind::PmDecision,
            confirmation_target(scope),
            pm_change::words(&scope.operation).map_or_else(
                || format!("Allow the PM to run `{}` once?", scope.operation),
                |words| format!("Allow the PM to {}, just this once?", words.ask),
            ),
            materials.to_string(),
        );
        item.options = OPERATION_CONFIRMATION_OPTIONS.map(str::to_owned).to_vec();
        item.reason = Some(reason.to_string());
        item.waiters.push(Waiter::Pm);
        item.confirms = Some(scope.clone());
        item.changed = changed.filter(ChangeCard::fits);
        queue.items.push(item.clone());
        Ok((item, true))
    })
}

/// A question gwt writes itself before it starts work the user has not agreed
/// to yet. The scope says what the answer covers, so an agent cannot raise one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartQuestion<'a> {
    pub scope: &'a OperationScope,
    pub issue: Option<u64>,
    pub target: &'a str,
    pub question: &'a str,
    pub materials: &'a str,
    /// The first one agrees; every other answer leaves the work unstarted.
    pub options: &'a [&'a str],
    pub reason: &'a str,
}

/// Ask a [`StartQuestion`]. The open card of the same scope and question is
/// reused; one of the same target about something else is replaced, because the user must
/// agree to what is asked now.
pub fn register_start_question(
    repo_path: &Path,
    asked: &StartQuestion<'_>,
) -> Result<DecisionItem> {
    let materials = asked.materials.trim();
    // Refused, not trimmed: the user must see every part of what they allow.
    if materials.is_empty() || materials.len() > MAX_TEXT_BYTES || asked.options.len() < 2 {
        return invalid("a start question requires 1 byte to 16 KiB of materials and two options");
    }
    update(repo_path, |queue| {
        if let Some(open) = queue.items.iter().find(|item| {
            item.status == DecisionStatus::Open
                && item.confirms.as_ref() == Some(asked.scope)
                && item.question == asked.question
        }) {
            return Ok((open.clone(), false));
        }
        let mut item = new_item(
            DecisionKind::PmDecision,
            asked.target.to_string(),
            asked.question.to_string(),
            materials.to_string(),
        );
        item.issue = asked.issue;
        item.options = asked
            .options
            .iter()
            .map(|option| (*option).to_owned())
            .collect();
        item.reason = Some(asked.reason.to_string());
        item.waiters.push(Waiter::Pm);
        item.confirms = Some(asked.scope.clone());
        let key = target_key(asked.target);
        for replaced in queue.items.iter_mut().filter(|old| {
            old.status == DecisionStatus::Open
                && old
                    .confirms
                    .as_ref()
                    .is_some_and(|scope| scope.operation == asked.scope.operation)
                && target_key(&old.target) == key
        }) {
            replaced.withdraw(
                GonePremise::Replaced,
                item.id.clone(),
                "What is asked changed before it was answered.".to_string(),
            );
            replaced.tell_waiting_sessions();
        }
        queue.items.push(item.clone());
        Ok((item, true))
    })
}

/// The card that asks for a boost. gwt writes every word of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoostQuestion {
    /// What exactly the answer covers.
    pub params_sha256: String,
    pub question: String,
    /// Why now, and what it would do.
    pub reason: String,
    /// What gwt looked up before it asked.
    pub materials: String,
    /// The first one agrees. Each with what it changes.
    pub options: [(String, String); 2],
}

/// Ask a [`BoostQuestion`]. An earlier card about a boost that is still open is
/// replaced: its numbers are no longer what would start.
pub fn register_boost_question(repo_path: &Path, asked: BoostQuestion) -> Result<DecisionItem> {
    update(repo_path, |queue| {
        let mut item = new_item(
            DecisionKind::PmDecision,
            "Boost".to_string(),
            asked.question,
            asked.materials,
        );
        let (options, effects): (Vec<_>, Vec<_>) = asked.options.into_iter().unzip();
        item.recommendation = options.first().cloned();
        item.options = options;
        item.option_effects = effects;
        item.reason = Some(asked.reason);
        item.confirms = Some(OperationScope {
            operation: BOOST_OPERATION.to_string(),
            params_sha256: asked.params_sha256,
        });
        for replaced in queue
            .items
            .iter_mut()
            .filter(|old| old.status == DecisionStatus::Open && old.asks_for_a_boost())
        {
            replaced.withdraw(
                GonePremise::Replaced,
                item.id.clone(),
                "gwt asks about a boost with newer numbers.".to_string(),
            );
        }
        queue.items.push(item.clone());
        Ok((item, true))
    })
}

/// The decision `id` as it stands, or `None` when it is not kept any more.
pub fn find(repo_path: &Path, id: &str) -> Result<Option<DecisionItem>> {
    let queue = read_queue(&queue_path(repo_path))?;
    Ok(queue.items.into_iter().find(|item| item.id == id))
}

/// One step that an ask-first rule holds back until the user allows it.
#[derive(Debug, Clone)]
pub struct RuleQuestion<'a> {
    pub scope: &'a OperationScope,
    /// Who wants to take the step, and on which Issue.
    pub waiter: Waiter,
    pub issue: Option<u64>,
    /// What the step does, in plain words.
    pub act: &'a str,
    pub rule: &'a str,
    /// The exact request.
    pub materials: &'a str,
    pub changed: ChangeCard,
}

/// Ask a [`RuleQuestion`]. The open card of the same step is reused, and the
/// answer goes to everyone who waits on it.
pub fn register_rule_question(repo_path: &Path, asked: RuleQuestion<'_>) -> Result<DecisionItem> {
    // Refused, not trimmed: the user must see every part of what they allow.
    if asked.materials.is_empty() || asked.materials.len() > MAX_TEXT_BYTES || !asked.changed.fits()
    {
        return invalid(
            "the step is too long to show on one card, and the user must see all of what they allow; ask in your own words with `decision.register`",
        );
    }
    update(repo_path, |queue| {
        if let Some(open) = queue.items.iter_mut().find(|item| {
            item.status == DecisionStatus::Open && item.confirms.as_ref() == Some(asked.scope)
        }) {
            let changed = add_waiter(open, asked.waiter);
            return Ok((open.clone(), changed));
        }
        let who = match asked.waiter {
            Waiter::Pm => "the PM",
            Waiter::Session { .. } => "the agent",
        };
        let mut item = new_item(
            DecisionKind::PmDecision,
            confirmation_target(asked.scope),
            format!("Allow {who} to {}, just this once?", asked.act),
            asked.materials.to_string(),
        );
        item.issue = asked.issue;
        item.options = OPERATION_CONFIRMATION_OPTIONS.map(str::to_owned).to_vec();
        item.reason = Some(format!("You asked to be asked first: {}", asked.rule));
        item.waiters.push(asked.waiter);
        item.confirms = Some(asked.scope.clone());
        item.changed = Some(asked.changed);
        queue.items.push(item.clone());
        Ok((item, true))
    })
}

/// Ask the user to approve a rule, to change one or to end one. The rule is
/// made by [`answer`], never by whoever proposed it.
pub fn register_rule_proposal(repo_path: &Path, proposal: RuleProposal) -> Result<DecisionItem> {
    update(repo_path, |queue| {
        let open = |item: &DecisionItem| item.status == DecisionStatus::Open;
        if let Some(existing) = queue.items.iter().find(|item| {
            open(item)
                && item
                    .rule
                    .as_ref()
                    .is_some_and(|asked| asked.asks_the_same(&proposal))
        }) {
            return Ok((existing.clone(), false));
        }
        let mut item = new_item(
            DecisionKind::PmDecision,
            RULE_TARGET.to_string(),
            proposal.question(),
            proposal.original.clone(),
        );
        item.options = proposal.options().map(str::to_owned).to_vec();
        item.changed = Some(ChangeCard::of_a_rule(&proposal));
        item.waiters.push(Waiter::Pm);
        for replaced in queue.items.iter_mut().filter(|old| {
            open(old)
                && old
                    .rule
                    .as_ref()
                    .is_some_and(|asked| proposal.takes_the_place_of(asked))
        }) {
            replaced.withdraw(
                GonePremise::Replaced,
                item.id.clone(),
                "Another change of the same rule was proposed.".to_string(),
            );
            replaced.tell_waiting_sessions();
        }
        item.rule = Some(proposal);
        queue.items.push(item.clone());
        Ok((item, true))
    })
}

/// How the newest question of one scope stands with the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartAnswer {
    Waiting,
    Agreed {
        answered_at: UtcTimestamp,
        /// What they said yes to.
        question: String,
    },
    /// The user's own words: another option, or what they typed.
    Other {
        text: String,
    },
}

/// The user's own answers to the questions of `operation`, newest per scope.
/// An answer by the PM or a CLI call, or on a bundled card, is not one.
pub fn start_answers(
    repo_path: &Path,
    operation: &str,
) -> Result<Vec<(OperationScope, StartAnswer)>> {
    let queue = read_queue(&queue_path(repo_path))?;
    let mut answers: Vec<(OperationScope, StartAnswer)> = Vec::new();
    for item in queue.items.iter().rev() {
        let Some(scope) = item
            .confirms
            .as_ref()
            .filter(|scope| scope.operation == operation)
        else {
            continue;
        };
        if answers.iter().any(|(seen, _)| seen == scope) {
            continue;
        }
        let answer = match (item.status, &item.answer) {
            (DecisionStatus::Open, _) => StartAnswer::Waiting,
            (DecisionStatus::Answered, Some(answer)) if answer.by == AnsweredBy::User => {
                if item.picked_option().is_some()
                    && item.picked_option() == item.options.first().map(String::as_str)
                {
                    StartAnswer::Agreed {
                        answered_at: answer.answered_at,
                        question: item.question.clone(),
                    }
                } else {
                    StartAnswer::Other {
                        text: answer.text.clone(),
                    }
                }
            }
            _ => continue,
        };
        answers.push((scope.clone(), answer));
    }
    Ok(answers)
}

fn keep_tail(mut text: String) -> String {
    while text.len() > MAX_TEXT_BYTES {
        match text.find('\n') {
            Some(end) => {
                text.drain(..=end);
            }
            None => {
                let mut start = text.len() - MAX_TEXT_BYTES;
                while !text.is_char_boundary(start) {
                    start += 1;
                }
                text.drain(..start);
            }
        }
    }
    text
}

fn open_index(queue: &QueueFile, id: &str) -> Result<usize> {
    let Some(index) = queue.items.iter().position(|item| item.id == id) else {
        return invalid(format!("decision {id} was not found"));
    };
    match queue.items[index].status {
        DecisionStatus::Open => Ok(index),
        status => invalid(format!(
            "decision {id} is no longer open ({})",
            serde_json::to_value(status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default()
        )),
    }
}

/// Follow bundling to the decision that actually carries the answer.
fn resolve_merged(queue: &QueueFile, id: &str) -> Result<usize> {
    let mut current = id.to_string();
    for _ in 0..=queue.items.len() {
        let Some(index) = queue.items.iter().position(|item| item.id == current) else {
            return invalid(format!("decision {current} was not found"));
        };
        match &queue.items[index].merged_into {
            Some(next) if queue.items[index].status == DecisionStatus::Merged => {
                current = next.clone()
            }
            _ => return Ok(index),
        }
    }
    invalid(format!("decision {id} has a cyclic merge chain"))
}

/// Wait on an existing decision instead of registering the same topic again.
/// An already answered decision is returned as-is so the caller reads its answer.
pub fn attach(repo_path: &Path, id: &str, session_id: &str) -> Result<DecisionItem> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return invalid("decision attach requires a session identity");
    }
    update(repo_path, |queue| {
        let index = resolve_merged(queue, id)?;
        let item = &mut queue.items[index];
        let changed = item.status == DecisionStatus::Open
            && add_waiter(
                item,
                Waiter::Session {
                    session_id: session_id.to_string(),
                },
            );
        Ok((item.clone(), changed))
    })
}

/// Bundle decisions that differ only in wording. Sessions waiting on the
/// bundled ones resume together with the answer to `into`.
pub fn merge(repo_path: &Path, into: &str, ids: &[String]) -> Result<DecisionItem> {
    if ids.is_empty() {
        return invalid("decision merge requires at least one decision to bundle");
    }
    update(repo_path, |queue| {
        let target = open_index(queue, into)?;
        let mut moved = Vec::new();
        for id in ids {
            if id == into {
                return invalid("a decision cannot be merged into itself");
            }
            let index = open_index(queue, id)?;
            // Whoever bundles does not choose what the user approves with it.
            if queue.items[index].rule.is_some() || queue.items[target].rule.is_some() {
                return invalid(
                    "a proposed rule is a card of its own; it cannot be bundled with another decision",
                );
            }
            if queue.items[index].is_about_an_audit() {
                return invalid(ONLY_THE_USER_ENDS_IT);
            }
            if queue.items[index].asks_for_a_boost() || queue.items[target].asks_for_a_boost() {
                return invalid(
                    "a boost is a card of its own; it cannot be bundled with another decision",
                );
            }
            // FR-010, FR-025: bundled the other way round, the user's question
            // would leave the user's queue and be the PM's to close.
            if queue.items[index].kind.reaches_user() && !queue.items[target].kind.reaches_user() {
                return invalid(format!(
                    "{id} waits for the user, and {into} does not; bundle {into} into {id} instead"
                ));
            }
            let item = &mut queue.items[index];
            item.status = DecisionStatus::Merged;
            item.merged_into = Some(into.to_string());
            moved.append(&mut item.waiters);
        }
        for waiter in moved {
            add_waiter(&mut queue.items[target], waiter);
        }
        Ok((queue.items[target].clone(), true))
    })
}

/// Whether an open decision asks the user, and so is not the PM's to answer.
pub fn is_for_the_user(repo_path: &Path, id: &str) -> Result<bool> {
    let queue = read_queue(&queue_path(repo_path))?;
    let index = open_index(&queue, id)?;
    Ok(queue.items[index].kind.reaches_user())
}

/// Record the answer. Every waiter gets a pending delivery, which gwtd sends
/// straight to the waiting session — never through the PM.
pub fn answer(repo_path: &Path, id: &str, text: &str, by: AnsweredBy) -> Result<DecisionItem> {
    let Some(text) = optional_text("answer", Some(text))? else {
        return invalid("decision answer must be nonempty");
    };
    update(repo_path, |queue| {
        let index = open_index(queue, id)?;
        let item = &mut queue.items[index];
        if item.rule.is_some() && by != AnsweredBy::User {
            return invalid(format!(
                "decision {id} asks the user to approve a rule, so only the user answers it, on a gwt screen"
            ));
        }
        if item.is_about_an_audit() && by != AnsweredBy::User {
            return invalid(ONLY_THE_USER_ENDS_IT);
        }
        if item.asks_for_a_boost() && by != AnsweredBy::User {
            return invalid(format!(
                "decision {id} asks the user for a boost, so only the user answers it, on a gwt screen"
            ));
        }
        item.status = DecisionStatus::Answered;
        item.needs_record = item.answer_belongs_in_a_record();
        item.answer = Some(DecisionAnswer {
            text,
            by,
            answered_at: UtcTimestamp::now(),
        });
        // Before the answer is kept: a rule that could not be saved leaves the
        // card open, and nobody is told that it holds.
        if let Some(proposal) = &item.rule {
            if item.picked_option().is_some()
                && item.picked_option() == item.options.first().map(String::as_str)
            {
                proposal.apply(repo_path)?;
            }
        }
        item.tell_others(by);
        Ok((item.clone(), true))
    })
}

/// Say where an answer was written down. A session that is not the PM may only
/// speak for a decision it waited on: `waited` says so of the sessions it is or
/// carries on.
pub fn record(
    repo_path: &Path,
    id: &str,
    outcome: RecordOutcome,
    waited: Option<&dyn Fn(&str) -> bool>,
) -> Result<DecisionItem> {
    let (RecordOutcome::Place(text) | RecordOutcome::Unneeded(text)) = &outcome;
    if text.trim().is_empty() || text.len() > MAX_RECORD_BYTES || text.contains('\n') {
        return invalid(
            "a decision record is one line of at most 300 bytes: where the answer is written, or why it need not be",
        );
    }
    update(repo_path, |queue| {
        let index = resolve_merged(queue, id)?;
        let waits = |item: &DecisionItem| {
            waited.is_none_or(|waited| {
                item.waiters.iter().any(
                    |waiter| matches!(waiter, Waiter::Session { session_id } if waited(session_id)),
                )
            })
        };
        let item = &mut queue.items[index];
        if !waits(item) {
            return invalid(format!(
                "decision {} is recorded by the PM or a session that waited for it",
                item.id
            ));
        }
        if item.status != DecisionStatus::Answered {
            return invalid(format!("decision {} has no answer to record", item.id));
        }
        item.record = Some(AnswerRecord {
            outcome,
            recorded_at: UtcTimestamp::now(),
        });
        Ok((item.clone(), true))
    })
}

/// The user says that an answered question need not have been asked, or takes
/// that back. Only gwt's own screens call this.
pub fn mark_needless(repo_path: &Path, id: &str, needless: bool) -> Result<DecisionItem> {
    update(repo_path, |queue| {
        let item = queue.items.iter_mut().find(|item| item.id == id);
        let Some(item) = item.filter(|item| item.can_be_needless()) else {
            return invalid("Only a question you answered can be marked.");
        };
        let changed = item.needless_at.is_some() != needless;
        if changed {
            item.needless_at = needless.then(UtcTimestamp::now);
        }
        Ok((item.clone(), changed))
    })
}

/// Take back a card whose premise is gone (FR-020 to FR-024). What waits for
/// it is told, so that it does not wait on; the PM is not told of its own act.
pub fn withdraw(
    repo_path: &Path,
    id: &str,
    gone: GonePremise,
    subject: &str,
    reason: &str,
    by: AnsweredBy,
) -> Result<DecisionItem> {
    let mut missing = Vec::new();
    let subject = required_text("subject", Some(subject), &mut missing)?;
    let reason = required_text("reason", Some(reason), &mut missing)?;
    if !missing.is_empty() {
        return invalid(format!(
            "decision withdrawal is missing required fields: {}",
            missing.join(", ")
        ));
    }
    update(repo_path, |queue| {
        let index = open_index(queue, id)?;
        if queue.items[index].is_about_an_audit() {
            return invalid(ONLY_THE_USER_ENDS_IT);
        }
        if gone == GonePremise::Replaced
            && !queue.items.iter().any(|item| {
                item.id == subject && item.id != id && item.status != DecisionStatus::Withdrawn
            })
        {
            return invalid(format!(
                "`{subject}` is not a decision that stands in for {id}; name the id of the one that does"
            ));
        }
        let item = &mut queue.items[index];
        if item.earlier.iter().any(|end| {
            end.withdrawal.as_ref().is_some_and(|before| {
                // A later day is no new reason.
                before.gone == gone && (before.subject == subject || gone == GonePremise::Expired)
            })
        }) {
            return invalid(format!(
                "the user took decision {id} up again after it was withdrawn for this; it waits for their answer"
            ));
        }
        item.withdraw(gone, subject, reason);
        item.tell_others(by);
        Ok((item.clone(), true))
    })
}

/// The user takes back an own answer, or decides after all what the PM took
/// back (FR-028, FR-029). The card waits again under the same id, and whoever
/// went on without it is told to wait. Only gwt's own screens call this.
pub fn reopen(repo_path: &Path, id: &str) -> Result<DecisionItem> {
    update(repo_path, |queue| {
        let Some(index) = queue.items.iter().position(|item| item.id == id) else {
            return invalid("This question is not in the list any more.");
        };
        let item = &queue.items[index];
        match item.status {
            DecisionStatus::Open => return invalid("This question already waits for you."),
            DecisionStatus::Withdrawn if item.kind.reaches_user() && item.confirms.is_none() => {}
            DecisionStatus::Answered if item.answer_can_be_taken_back() => {}
            DecisionStatus::Answered if item.kind.reaches_user() => {
                return invalid(
                    "This answer allowed one step, so it cannot be taken back here. Tell the PM what should change.",
                )
            }
            _ => return invalid("This question is not yours to take up again. Tell the PM."),
        }
        let replacement = item
            .withdrawal
            .as_ref()
            .filter(|withdrawal| withdrawal.gone == GonePremise::Replaced)
            .map(|withdrawal| withdrawal.subject.as_str());
        let key = target_key(&item.target);
        if queue.items.iter().any(|other| {
            other.status == DecisionStatus::Open
                && other.id != id
                && (replacement == Some(other.id.as_str())
                    || (other.issue == item.issue
                        && other.kind == item.kind
                        && target_key(&other.target) == key))
        }) {
            return invalid("A newer question asks this now. Answer that one.");
        }
        let item = &mut queue.items[index];
        let end = EarlierEnd {
            answer: item.answer.take(),
            withdrawal: item.withdrawal.take(),
            record: item.record.take(),
            reopened_at: UtcTimestamp::now(),
        };
        // The PM took it back and its waiters went on, so the PM hears the
        // answer too and sees to what it changes.
        if end.withdrawal.is_some() {
            add_waiter(item, Waiter::Pm);
        }
        item.earlier.push(end);
        item.needless_at = None;
        item.status = DecisionStatus::Open;
        item.deferred_seq = None;
        item.tell_waiters();
        Ok((item.clone(), true))
    })
}

/// "Decide later": the decision keeps waiting and moves to the queue's tail.
pub fn defer(repo_path: &Path, id: &str) -> Result<DecisionItem> {
    update(repo_path, |queue| {
        let index = open_index(queue, id)?;
        queue.next_seq += 1;
        queue.items[index].deferred_seq = Some(queue.next_seq);
        Ok((queue.items[index].clone(), true))
    })
}

/// The card says a PM operation in plain words. The PM acts on its exact name
/// and runs, so the answer it receives carries them.
fn operation_note(item: &DecisionItem) -> String {
    let (operation, ends) =
        if let Some(operation) = item.target.strip_prefix(RATIFICATION_TARGET_PREFIX) {
            let changes = item.changed.iter().flat_map(|card| &card.changes);
            let runs: Vec<&str> = changes
                .filter_map(|change| change.attempt_id.as_deref())
                .collect();
            if runs.is_empty() {
                return String::new();
            }
            let more = item.changed.as_ref().map_or(0, |card| card.older) + runs.len()
                - runs.len().min(NAMED_RUNS);
            let mut ends = format!(
                ", attempts {}",
                runs[..runs.len().min(NAMED_RUNS)].join(", ")
            );
            if more > 0 {
                ends.push_str(&format!(" and {more} earlier in pm-operation-audit.jsonl"));
            }
            (operation, ends)
        } else if let Some(scope) = item
            .confirms
            .as_ref()
            .filter(|_| item.target.starts_with(CONFIRMATION_TARGET_PREFIX))
        {
            (scope.operation.as_str(), format!(", decision {}", item.id))
        } else {
            return String::new();
        };
    format!(" (operation `{operation}`{ends})")
}

pub fn delivery_message(item: &DecisionItem, waiter: &Waiter) -> String {
    if let Some(withdrawal) = &item.withdrawal {
        return format!(
            "{NOTICE}The decision you were waiting for was withdrawn, not answered: {} ({}).\n\
             Decision {} ({}).\n\
             Question: {}\n\
             Why: {}\n\
             {NOTICE_NOT_AN_ANSWER}\n\
             {NOTICE_WITHDRAWN_END}",
            withdrawal.gone.text(),
            withdrawal.subject,
            item.id,
            item.target,
            item.question,
            withdrawal.reason,
        );
    }
    let before = item.earlier.last();
    if let (DecisionStatus::Open, Some(end)) = (item.status, before) {
        let what = match (&end.answer, &end.withdrawal) {
            (Some(answer), _) => format!(
                "The user took back the answer \"{}\". Do not act on it any more.",
                answer.text
            ),
            _ => "The user decides this after all, although it was withdrawn.".to_string(),
        };
        return format!(
            "{NOTICE}{what}\n\
             Decision {} ({}).\n\
             Question: {}\n\
             {NOTICE_REOPENED_END}",
            item.id, item.target, item.question
        );
    }
    let answer = item.answer.as_ref();
    let text = answer
        .map(|answer| answer.text.as_str())
        .unwrap_or_default();
    // Said again, because the message that took the earlier one back may not
    // have been read yet.
    let instead = before
        .and_then(|end| end.answer.as_ref())
        .map(|before| format!(" (instead of the earlier answer \"{}\")", before.text))
        .unwrap_or_default();
    if *waiter == Waiter::Pm {
        return format!(
            "{ANSWER_TO_PM}{}\"{}: {text}{instead}",
            item.question,
            operation_note(item)
        );
    }
    let by = match answer.map(|answer| answer.by) {
        Some(AnsweredBy::Pm) => "the PM",
        Some(AnsweredBy::Cli) => "a direct CLI call",
        _ => "the user",
    };
    let issue = item
        .issue
        .map(|number| format!("Issue #{number}, "))
        .unwrap_or_default();
    format!(
        "{NOTICE}The decision you were waiting for was answered by {by}.\n\
         Decision {} ({issue}{}).\n\
         Question: {}\n\
         Answer: {text}{instead}\n\
         {NOTICE_ANSWERED_END}{}",
        item.id,
        item.target,
        item.question,
        if item.waits_for_record() {
            NOTICE_RECORD
        } else {
            ""
        }
    )
}

/// How long the queue's own notice at the start of `text` is, when a whole
/// one stands there. Whatever follows it is someone's words.
pub fn notice_length(text: &str) -> Option<usize> {
    if !text.starts_with(NOTICE) {
        return None;
    }
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        end += line.len();
        if [
            NOTICE_WITHDRAWN_END,
            NOTICE_REOPENED_END,
            NOTICE_ANSWERED_END,
        ]
        .contains(&line.trim_end().trim_end_matches(NOTICE_RECORD))
        {
            return Some(end - (line.len() - line.trim_end().len()));
        }
    }
    None
}

/// Whether `text` is the message that handed the PM an answer. The queue
/// already holds it, so it is no new request. A PM's hook runs in a worktree
/// inside the project's own directory, so it names that directory.
pub fn is_answer_to_the_pm(project_dir: &Path, text: &str) -> Result<bool> {
    if !text.starts_with(ANSWER_TO_PM) {
        return Ok(false);
    }
    let queue = read_queue(&queue_path_in(project_dir))?;
    Ok(queue.items.iter().any(|item| {
        item.answer.is_some() && delivery_message(item, &Waiter::Pm).trim() == text.trim()
    }))
}

/// Answers, withdrawals and reopenings that have not reached their waiter yet.
pub fn pending_deliveries(repo_path: &Path) -> Result<Vec<PendingDelivery>> {
    let queue = read_queue(&queue_path(repo_path))?;
    Ok(queue
        .items
        .iter()
        .filter(|item| item.status != DecisionStatus::Merged)
        .flat_map(|item| {
            item.deliveries
                .iter()
                .filter(|delivery| delivery.delivered_at.is_none())
                .map(|delivery| PendingDelivery {
                    decision_id: item.id.clone(),
                    waiter: delivery.waiter.clone(),
                    news: item.news(),
                    message: delivery_message(item, &delivery.waiter),
                })
        })
        .collect())
}

/// Whether this session waits here: for an answer to an open question, or for
/// an answer that is still on its way to it.
pub fn session_waits(repo_path: &Path, session_id: &str) -> Result<bool> {
    let queue = read_queue(&queue_path(repo_path))?;
    let is_it =
        |waiter: &Waiter| matches!(waiter, Waiter::Session { session_id: id } if id == session_id);
    Ok(queue.items.iter().any(|item| match item.status {
        DecisionStatus::Open => item.waiters.iter().any(is_it),
        DecisionStatus::Merged => false,
        DecisionStatus::Answered | DecisionStatus::Withdrawn => item
            .deliveries
            .iter()
            .any(|delivery| delivery.delivered_at.is_none() && is_it(&delivery.waiter)),
    }))
}

/// Record that one waiter has `news`. A card that moved on meanwhile keeps
/// its newer message pending.
pub fn mark_delivered(repo_path: &Path, id: &str, waiter: &Waiter, news: usize) -> Result<()> {
    update(repo_path, |queue| {
        let mut changed = false;
        for delivery in queue
            .items
            .iter_mut()
            .filter(|item| item.id == id && item.news() == news)
            .flat_map(|item| item.deliveries.iter_mut())
            .filter(|delivery| delivery.waiter == *waiter && delivery.delivered_at.is_none())
        {
            delivery.delivered_at = Some(UtcTimestamp::now());
            changed = true;
        }
        Ok(((), changed))
    })
}

/// The single place the waiting count is computed.
fn snapshot_of(queue: &QueueFile, search: &AnswerSearch) -> QueueSnapshot {
    let mut fresh: Vec<(usize, &DecisionItem)> = queue
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.waits_for_user())
        .collect();
    let now = UtcTimestamp::now();
    // Newest first; a deferred decision keeps waiting behind all of them, and
    // an old one behind those.
    fresh.sort_by_key(|(index, item)| {
        (
            item.old_for_days(now).is_some(),
            item.deferred_seq.unwrap_or(0),
            std::cmp::Reverse((item.waiting_since(), *index)),
        )
    });
    let items: Vec<DecisionItem> = fresh
        .into_iter()
        .map(|(_, item)| item.clone().with_its_age(now))
        .collect();
    let mut withdrawn: Vec<(UtcTimestamp, &DecisionItem)> = queue
        .items
        .iter()
        .filter(|item| item.kind.reaches_user())
        .filter_map(|item| Some((item.withdrawal.as_ref()?.withdrawn_at, item)))
        .collect();
    withdrawn.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let mut answered: Vec<(UtcTimestamp, &DecisionItem, &DecisionAnswer)> = queue
        .items
        .iter()
        .filter(|item| item.status == DecisionStatus::Answered && item.kind.reaches_user())
        .filter_map(|item| {
            item.answer
                .as_ref()
                .map(|said| (said.answered_at, item, said))
        })
        .filter(|(_, item, said)| search.finds(item, said))
        .collect();
    answered.sort_by_key(|(at, ..)| std::cmp::Reverse(*at));
    QueueSnapshot {
        waiting_count: items.len(),
        items,
        answered_count: answered.len(),
        unrecorded_count: queue
            .items
            .iter()
            .filter(|item| item.waits_for_record())
            .count(),
        withdrawn: withdrawn
            .into_iter()
            .take(SHOWN_WITHDRAWN)
            .map(|(_, item)| item.clone())
            .collect(),
        answered: answered
            .into_iter()
            .take(search.limit)
            .map(|(_, item, said)| AnsweredDecision {
                id: item.id.clone(),
                issue: item.issue,
                question: item.question.clone(),
                answer: said.clone(),
                waits_for_record: item.waits_for_record(),
                record: item.record.clone(),
                can_take_back: item.answer_can_be_taken_back(),
                can_be_needless: item.can_be_needless(),
                needless: item.needless_at.is_some(),
            })
            .collect(),
    }
}

pub fn snapshot(repo_path: &Path) -> Result<QueueSnapshot> {
    snapshot_with_answers(repo_path, &AnswerSearch::default())
}

/// The same snapshot with the answers that `search` asks for.
pub fn snapshot_with_answers(repo_path: &Path, search: &AnswerSearch) -> Result<QueueSnapshot> {
    Ok(snapshot_of(&read_queue(&queue_path(repo_path))?, search))
}

/// The answers nobody has written down yet, the oldest first.
pub fn unrecorded(repo_path: &Path) -> Result<Vec<DecisionItem>> {
    Ok(read_queue(&queue_path(repo_path))?
        .items
        .into_iter()
        .filter(DecisionItem::waits_for_record)
        .collect())
}

/// Decisions for one issue (or all), so an agent checks before registering.
pub fn list(
    repo_path: &Path,
    issue: Option<u64>,
    include_closed: bool,
) -> Result<Vec<DecisionItem>> {
    let now = UtcTimestamp::now();
    Ok(read_queue(&queue_path(repo_path))?
        .items
        .into_iter()
        .filter(|item| issue.is_none() || item.issue == issue)
        .filter(|item| include_closed || item.status == DecisionStatus::Open)
        .map(|item| item.with_its_age(now))
        .collect())
}

/// Bridge decisions the PM raised through its reports into the queue.
///
/// Idempotent: a report is imported once, keyed by its id. A report whose
/// event was later resolved, or replaced by a newer revision, withdraws its
/// still-open queue entry. Also takes back what gwt no longer asks.
pub fn sync_pm_report_decisions(repo_path: &Path) -> Result<()> {
    let journal = pm_report::load_report_journal(repo_path)?;
    let mut waiting = Vec::new();
    let mut retired = Vec::new();
    let mut linked = BTreeMap::new();
    for receipt in &journal.receipts {
        for decision in &receipt.decisions {
            if let Some(report_id) = &decision.report_id {
                linked.insert(
                    report_id.clone(),
                    (decision.episode_id.clone(), decision.event_id.clone()),
                );
            }
        }
    }
    let mut latest = BTreeMap::new();
    for report in &journal.reports {
        if let Some(event) = linked.get(&report.id) {
            latest.insert(event.clone(), report.id.clone());
        }
    }
    let events = journal.events();
    for report in journal
        .reports
        .iter()
        .filter(|report| report.kind == PmReportKind::Decision)
    {
        let current = match linked.get(&report.id) {
            None => true,
            Some(event) => {
                latest.get(event) == Some(&report.id)
                    && events.iter().any(|revision| {
                        (&revision.episode_id, &revision.event_id) == (&event.0, &event.1)
                            && revision.kind == PmReportKind::Decision
                            && !matches!(
                                revision.state.status,
                                ReportStatus::Completed | ReportStatus::Resolved
                            )
                    })
            }
        };
        if current {
            waiting.push(report);
        } else {
            retired.push(report.id.as_str());
        }
    }
    if waiting.is_empty() && retired.is_empty() && !queue_path(repo_path).exists() {
        return Ok(());
    }
    let now = UtcTimestamp::now();
    update(repo_path, |queue| {
        let mut changed = false;
        for item in queue.items.iter_mut().filter(|item| {
            item.status == DecisionStatus::Open
                // The user decides it after all, whatever became of the report.
                && item.earlier.iter().all(|end| end.withdrawal.is_none())
                && item
                    .source_report_id
                    .as_deref()
                    .is_some_and(|id| retired.contains(&id))
        }) {
            let report = item.source_report_id.clone().unwrap_or_default();
            item.withdraw(
                GonePremise::ReportClosed,
                report,
                "The PM resolved the report it came from, or replaced it with a newer one.".into(),
            );
            item.tell_waiting_sessions();
            changed = true;
        }
        for report in waiting {
            if queue
                .items
                .iter()
                .any(|item| item.source_report_id.as_deref() == Some(report.id.as_str()))
            {
                continue;
            }
            let summary = report.structured.as_ref().map(|report| &report.summary);
            let packet = summary.and_then(|summary| summary.decision.as_ref());
            let first_line = report.body.lines().next().unwrap_or_default().trim();
            let question = packet
                .map(|packet| packet.question.clone())
                .or_else(|| summary.map(|summary| summary.result.clone()))
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| {
                    if first_line.is_empty() {
                        "Decision needed".to_string()
                    } else {
                        first_line.to_string()
                    }
                });
            let mut item = new_item(
                DecisionKind::PmDecision,
                format!("pm-report:{}", report.id),
                question,
                summary
                    .map(|summary| summary.result.clone())
                    .unwrap_or_default(),
            );
            item.created_at = report.created_at;
            item.source_report_id = Some(report.id.clone());
            item.impact = summary.and_then(|summary| summary.impact.clone());
            item.owner = summary.and_then(|summary| summary.owner.clone());
            match packet {
                Some(packet) => {
                    item.options = packet.options.clone();
                    item.recommendation = Some(packet.recommendation.clone());
                    item.reason = Some(packet.reason.clone());
                }
                // An untyped report has no packet: keep its text for the card.
                None => item.detail_text = Some(report.body.clone()),
            }
            item.waiters.push(Waiter::Pm);
            queue.items.push(item);
            changed = true;
        }
        // One that the user took up again stays, whatever it is.
        for item in queue
            .items
            .iter_mut()
            .filter(|item| item.status == DecisionStatus::Open && item.earlier.is_empty())
        {
            let Some(why) = item.needs_nobody(now) else {
                continue;
            };
            item.withdraw(GonePremise::ReportClosed, item.target.clone(), why.into());
            item.tell_waiting_sessions();
            changed = true;
        }
        Ok(((), changed))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedGwtHome;

    fn registration(issue: u64, kind: &str, target: &str, session: &str) -> Registration {
        Registration {
            issue: Some(issue),
            kind: Some(kind.into()),
            target: Some(target.into()),
            question: Some("Which storage should the queue use?".into()),
            materials: Some("Both options pass the existing tests.".into()),
            options: vec!["Keep JSON".into(), "Move to SQLite".into()],
            option_effects: Vec::new(),
            recommendation: Some("Keep JSON".into()),
            reason: Some("Smallest change".into()),
            against: Some("One file grows with every decision.".into()),
            unknowns: Some("How large it gets in a year.".into()),
            session_id: Some(session.into()),
            from_pm: false,
            ask_for_the_whole: false,
        }
    }

    fn scoped() -> (tempfile::TempDir, ScopedGwtHome, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        (home, guard, repo)
    }

    fn run(attempt: &str, on: bool) -> Change {
        pm_change::done(
            UtcTimestamp::now(),
            attempt,
            "update.settings.set",
            &serde_json::json!({"auto_apply_updates":on}),
            &serde_json::json!({"auto_apply_updates":!on}),
        )
    }

    /// FR-033: what the PM changed reads as a change, newest first, and the
    /// PM still learns which operation and which runs the answer is about.
    #[test]
    fn what_the_pm_changed_is_said_in_plain_words_and_every_run_stays() {
        let (_home, _guard, repo) = scoped();
        let kept = |entry: &str, attempt: &str, on| {
            register_pm_ratification(&repo, "update.settings.set", entry, run(attempt, on)).unwrap()
        };
        kept(
            "- t1: {\"auto_apply_updates\":true} (attempt run-1)",
            "run-1",
            true,
        );
        let card = kept(
            "- t2: {\"auto_apply_updates\":false} (attempt run-2)",
            "run-2",
            false,
        );
        assert_eq!(
            card.question,
            "The PM changed whether gwt updates itself. Keep or undo it?"
        );
        assert_eq!(card.options, PM_RATIFICATION_OPTIONS);
        let changed = card.changed.as_ref().unwrap();
        assert_eq!(changed.older, 0);
        assert_eq!(changed.changes.len(), 2);
        assert_eq!(changed.summary(), "Update gwt by itself: On → Off");
        assert!(card.materials.contains("run-1") && card.materials.contains("run-2"));
        answer(
            &repo,
            &card.id,
            PM_RATIFICATION_OPTIONS[1],
            AnsweredBy::User,
        )
        .unwrap();
        let told = pending_deliveries(&repo).unwrap().remove(0).message;
        assert_eq!(
            told,
            "Answer to \"The PM changed whether gwt updates itself. Keep or undo it?\" (operation `update.settings.set`, attempts run-2, run-1): Undo — the PM rolls the change back"
        );
    }

    /// FR-033: a card an older gwt wrote stays as it was until the PM changes
    /// something again; its runs are then counted and their text is kept.
    #[test]
    fn a_card_from_before_still_reads_and_is_answered() {
        let (_home, _guard, repo) = scoped();
        let old = register_owner_decision(
            &repo,
            &OwnerDecision {
                target: "pm-operation:update.settings.set",
                question: "Keep or undo the PM's `update.settings.set` changes?",
                materials: "- t1: {} (attempt old-1)\n- t2: {} (attempt old-2)",
                options: &PM_RATIFICATION_OPTIONS,
                reason: "why",
            },
            false,
        )
        .unwrap();
        assert!(!fs::read_to_string(queue_path(&repo))
            .unwrap()
            .contains("changed"));
        assert_eq!(operation_note(&old), "");
        let card = register_pm_ratification(&repo, "update.settings.set", "- t3", run("new", true))
            .unwrap();
        assert_eq!(card.id, old.id);
        let changed = card.changed.as_ref().unwrap();
        assert_eq!((changed.older, changed.changes.len()), (2, 1));
        assert!(card.materials.starts_with(&old.materials));
        let answered = answer(
            &repo,
            &card.id,
            PM_RATIFICATION_OPTIONS[0],
            AnsweredBy::User,
        )
        .unwrap();
        assert!(delivery_message(&answered, &Waiter::Pm)
            .contains("attempts new and 2 earlier in pm-operation-audit.jsonl"));
    }

    /// FR-033: the approval says what it lets happen, and only a card that can
    /// hold every value replaces the exact text.
    #[test]
    fn an_approval_is_asked_in_plain_words_with_every_value() {
        let (_home, _guard, repo) = scoped();
        let scope = confirmed_scope();
        let asked = |value: &str| {
            let mut card = ChangeCard::new(&scope.operation, 0);
            card.add(pm_change::asked(
                &scope.operation,
                &serde_json::json!({"number":12,"note":value}),
                &serde_json::Value::Null,
                Some("It is finished"),
                Vec::new(),
            ));
            card
        };
        let card = register_operation_confirmation(&repo, &scope, "- 12", "why", Some(asked("n")))
            .unwrap();
        assert_eq!(
            card.question,
            "Allow the PM to delete a theme, just this once?"
        );
        assert_eq!(
            card.changed.as_ref().unwrap().summary(),
            "Note: \"n\"\nTheme: #12\nWhy: It is finished"
        );
        assert_eq!(card.options, OPERATION_CONFIRMATION_OPTIONS);
        let answered = answer(&repo, &card.id, APPROVE_OPERATION, AnsweredBy::User).unwrap();
        assert_eq!(
            delivery_message(&answered, &Waiter::Pm),
            format!(
                "Answer to \"{}\" (operation `pm.theme.delete`, decision {}): {APPROVE_OPERATION}",
                card.question, card.id
            )
        );
        let long = asked(&"x".repeat(MAX_TEXT_BYTES));
        let card =
            register_operation_confirmation(&repo, &scope, "- 12", "why", Some(long)).unwrap();
        assert_eq!(card.changed, None, "its text still shows all of it");
    }

    fn confirmed_scope() -> OperationScope {
        crate::pm_authorization::OperationIntent {
            operation: "pm.theme.delete".into(),
            params: serde_json::json!({"number":12}),
        }
        .scope()
        .unwrap()
    }

    /// FR-031: what the PM closes may leave both out, gwt's own cards carry
    /// neither, and a queue written before they existed still reads.
    #[test]
    fn only_what_an_agent_puts_to_the_user_must_say_what_speaks_against_it() {
        let (_home, _guard, repo) = scoped();
        let one_sided = |kind: &str| Registration {
            against: None,
            unknowns: Some(" ".into()),
            ..registration(1, kind, kind, "a")
        };
        for kind in ["product", "scope"] {
            let error = register(&repo, &one_sided(kind)).unwrap_err().to_string();
            assert!(
                error.contains("against") && error.contains("unknowns"),
                "{error}"
            );
        }
        let technical = register(&repo, &one_sided("technical")).unwrap().item;
        assert_eq!((technical.against, technical.unknowns), (None, None));
        register_operation_confirmation(&repo, &confirmed_scope(), "- number: 12", "why", None)
            .unwrap();
        let saved = fs::read_to_string(queue_path(&repo)).unwrap();
        assert!(!saved.contains("against") && !saved.contains("unknowns"));
        assert_eq!(list(&repo, None, false).unwrap().len(), 2);
    }

    /// AC-023: the asker waits until the answer has reached it, and only the
    /// asker does.
    #[test]
    fn a_session_waits_until_its_answer_has_reached_it() {
        let (_home, _guard, repo) = scoped();
        assert!(!session_waits(&repo, "a").unwrap());
        let asked = register(&repo, &registration(1, "product", "word", "a"))
            .unwrap()
            .item;
        assert!(session_waits(&repo, "a").unwrap());
        assert!(!session_waits(&repo, "b").unwrap());
        answer(&repo, &asked.id, "1. A", AnsweredBy::User).unwrap();
        assert!(session_waits(&repo, "a").unwrap(), "on its way");
        for pending in pending_deliveries(&repo).unwrap() {
            mark_delivered(&repo, &asked.id, &pending.waiter, pending.news).unwrap();
        }
        assert!(!session_waits(&repo, "a").unwrap());
    }

    /// Issue #7518: an approval is for what the user just saw. A day later, or
    /// after the card was bundled into another decision, it is asked again.
    #[test]
    fn an_operation_approval_expires_and_is_never_inherited_by_bundling() {
        let (_home, _guard, repo) = scoped();
        let scope = confirmed_scope();
        assert_eq!(
            operation_confirmation(&repo, &scope).unwrap(),
            OperationConfirmation::None
        );
        let card =
            register_operation_confirmation(&repo, &scope, "- number: 12", "why", None).unwrap();
        let same =
            register_operation_confirmation(&repo, &scope, "other text", "why", None).unwrap();
        assert_eq!(same, card, "an open card is reused as written");
        answer(&repo, &card.id, APPROVE_OPERATION, AnsweredBy::User).unwrap();
        assert_eq!(
            operation_confirmation(&repo, &scope).unwrap(),
            OperationConfirmation::Approved(card.id.clone())
        );
        update(&repo, |queue| {
            let answer = queue.items[0].answer.as_mut().unwrap();
            answer.answered_at =
                UtcTimestamp::from_unix_seconds(answer.answered_at.timestamp() - 25 * 3600)
                    .unwrap();
            Ok(((), true))
        })
        .unwrap();
        assert_eq!(
            operation_confirmation(&repo, &scope).unwrap(),
            OperationConfirmation::None
        );

        let bundled = register_operation_confirmation(&repo, &scope, "again", "why", None).unwrap();
        let into = register(&repo, &registration(1, "scope", "harmless", "agent"))
            .unwrap()
            .item;
        merge(&repo, &into.id, &[bundled.id]).unwrap();
        answer(&repo, &into.id, APPROVE_OPERATION, AnsweredBy::User).unwrap();
        assert_eq!(
            operation_confirmation(&repo, &scope).unwrap(),
            OperationConfirmation::None
        );
        let long = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(register_operation_confirmation(&repo, &scope, &long, "why", None).is_err());
    }

    #[test]
    fn registration_missing_required_fields_is_refused_and_writes_nothing() {
        let (_home, _guard, repo) = scoped();
        let error = register(&repo, &Registration::default())
            .unwrap_err()
            .to_string();
        for field in [
            "issue",
            "kind",
            "target",
            "question",
            "materials",
            "session_id",
        ] {
            assert!(error.contains(field), "{field} missing from: {error}");
        }
        // A user-facing kind must carry the choices the user decides from.
        let mut product = registration(7742, "product", "storage", "s1");
        product.options.clear();
        product.recommendation = None;
        let error = register(&repo, &product).unwrap_err().to_string();
        assert!(
            error.contains("options") && error.contains("recommendation"),
            "{error}"
        );
        // The PM-raised kind is not an entrance for agents.
        let error = register(&repo, &registration(7742, "pm_decision", "storage", "s1"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not registrable"), "{error}");
        let mut blank = registration(7742, "technical", "storage", "s1");
        blank.question = Some("  \n ".into());
        assert!(register(&repo, &blank).is_err());
        assert!(!queue_path(&repo).exists());
        assert_eq!(snapshot(&repo).unwrap(), QueueSnapshot::default());
    }

    #[test]
    fn technical_registration_needs_no_options() {
        let (_home, _guard, repo) = scoped();
        let mut input = registration(7742, "technical", "storage", "s1");
        input.options.clear();
        input.recommendation = None;
        let outcome = register(&repo, &input).unwrap();
        assert!(outcome.created);
        // The PM closes it; it never counts toward the user's waiting decisions.
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 0);
        assert_eq!(list(&repo, Some(7742), false).unwrap(), [outcome.item]);
    }

    /// pm-evaluation-and-audit AC-003.
    #[test]
    fn only_a_question_the_user_answered_can_be_marked_needless() {
        let (_home, _guard, repo) = scoped();
        let ask = |kind: &str, target: &str| {
            let input = registration(7742, kind, target, "s1");
            register(&repo, &input).unwrap().item.id
        };
        let mine = ask("product", "storage");
        assert!(mark_needless(&repo, &mine, true).is_err(), "still open");
        let answered = answer(&repo, &mine, "Use one file", AnsweredBy::User).unwrap();
        let marked = mark_needless(&repo, &mine, true).unwrap();
        assert!(marked.needless_at.is_some());
        assert_eq!(marked.answer, answered.answer);
        let shown = snapshot(&repo).unwrap().answered.remove(0);
        assert!(shown.can_be_needless && shown.needless);
        assert_eq!(mark_needless(&repo, &mine, false).unwrap(), answered);

        let pms = ask("technical", "names");
        answer(&repo, &pms, "Keep them", AnsweredBy::Pm).unwrap();
        assert!(mark_needless(&repo, &pms, true).is_err(), "the PM's own");

        mark_needless(&repo, &mine, true).unwrap();
        let again = reopen(&repo, &mine).unwrap();
        assert_eq!(again.needless_at, None, "it is asked once more");
    }

    #[test]
    fn same_issue_kind_and_target_returns_the_existing_decision() {
        let (_home, _guard, repo) = scoped();
        let first = register(&repo, &registration(7742, "product", "Queue storage", "s1")).unwrap();
        let second = register(
            &repo,
            &registration(7742, "product", "  queue   STORAGE ", "s2"),
        )
        .unwrap();
        assert!(first.created);
        assert!(!second.created);
        assert_eq!(second.item.id, first.item.id);
        // The second caller waits on the existing decision.
        assert_eq!(second.item.waiters.len(), 2);
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 1);
        // A different kind, target or issue is a different decision.
        for other in [
            registration(7742, "scope", "Queue storage", "s1"),
            registration(7742, "product", "Queue order", "s1"),
            registration(7743, "product", "Queue storage", "s1"),
        ] {
            assert!(register(&repo, &other).unwrap().created);
        }
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 4);
        assert_eq!(list(&repo, Some(7742), false).unwrap().len(), 3);
    }

    fn shown(repo: &Path, id: &str) -> DecisionItem {
        list(repo, None, true)
            .unwrap()
            .into_iter()
            .find(|item| item.id == id)
            .unwrap()
    }

    /// FR-028: a card whose answer the user takes back waits again, first in
    /// the queue, and every waiter hears that the answer no longer holds.
    #[test]
    fn an_answer_taken_back_waits_again_and_its_waiters_are_told() {
        let (_home, _guard, repo) = scoped();
        let register = |target: &str| {
            register(&repo, &registration(7742, "product", target, "s1"))
                .unwrap()
                .item
        };
        let item = register("storage");
        defer(&repo, &item.id).unwrap();
        assert!(reopen(&repo, &item.id).is_err(), "it already waits");
        answer(&repo, &item.id, "1. Keep JSON", AnsweredBy::User).unwrap();
        let first = pending_deliveries(&repo).unwrap().remove(0);
        register("index");

        assert!(snapshot(&repo).unwrap().answered[0].can_take_back);
        reopen(&repo, &item.id).unwrap();

        let now = snapshot(&repo).unwrap();
        assert_eq!((now.waiting_count, now.answered.len()), (2, 0));
        assert_eq!(now.items[0].id, item.id);
        assert_eq!(
            now.items[0].earlier[0].answer.as_ref().unwrap().text,
            "1. Keep JSON"
        );
        let told = pending_deliveries(&repo).unwrap();
        assert_eq!(told.len(), 1);
        assert!(told[0]
            .message
            .contains("took back the answer \"1. Keep JSON\""));
        // The first message was still on its way: its receipt says nothing
        // about this one.
        assert_ne!(first.news, told[0].news);
        mark_delivered(&repo, &item.id, &first.waiter, first.news).unwrap();
        assert_eq!(pending_deliveries(&repo).unwrap(), told);

        answer(&repo, &item.id, "2. Move to SQLite", AnsweredBy::User).unwrap();
        let told = pending_deliveries(&repo).unwrap();
        assert_eq!(told.len(), 1);
        assert!(told[0]
            .message
            .contains("2. Move to SQLite (instead of the earlier answer \"1. Keep JSON\")"));
    }

    /// FR-028: what an answer allowed once is not taken back here, and neither
    /// is a card another one asks by now.
    #[test]
    fn an_answer_that_was_acted_on_or_asked_anew_is_not_taken_back() {
        let (_home, _guard, repo) = scoped();
        let allowed =
            register_operation_confirmation(&repo, &confirmed_scope(), "- number: 12", "why", None)
                .unwrap();
        answer(&repo, &allowed.id, APPROVE_OPERATION, AnsweredBy::User).unwrap();
        let report = register_owner_decision(
            &repo,
            &OwnerDecision {
                target: &format!("{FEEDBACK_TARGET_PREFIX}1"),
                question: "Send it?",
                materials: "all of it",
                options: &["Send", "Keep"],
                reason: "public",
            },
            false,
        )
        .unwrap();
        answer(&repo, &report.id, "1. Send", AnsweredBy::User).unwrap();
        let technical = register(&repo, &registration(1, "technical", "index", "s1"))
            .unwrap()
            .item;
        answer(&repo, &technical.id, "B-tree", AnsweredBy::Pm).unwrap();
        for id in [&allowed.id, &report.id, &technical.id] {
            assert!(reopen(&repo, id).is_err());
        }
        assert!(snapshot(&repo)
            .unwrap()
            .answered
            .iter()
            .all(|answered| !answered.can_take_back));

        let asked = registration(1, "product", "storage", "s1");
        let old = register(&repo, &asked).unwrap().item;
        answer(&repo, &old.id, "Keep JSON", AnsweredBy::User).unwrap();
        register(&repo, &asked).unwrap();
        let error = reopen(&repo, &old.id).unwrap_err().to_string();
        assert!(error.contains("A newer question asks this now"), "{error}");
        assert_eq!(shown(&repo, &old.id).status, DecisionStatus::Answered);
    }

    /// FR-029: the user decides what the PM took back. The PM cannot take it
    /// back again for the same reason, and hears the answer.
    #[test]
    fn a_withdrawn_card_the_user_takes_up_waits_for_the_answer() {
        let (_home, _guard, repo) = scoped();
        let item = register(&repo, &registration(1, "product", "storage", "s1"))
            .unwrap()
            .item;
        let gone = GonePremise::PrMerged;
        withdraw(
            &repo,
            &item.id,
            gone,
            "#12",
            "Merged without it",
            AnsweredBy::Pm,
        )
        .unwrap();

        let open = reopen(&repo, &item.id).unwrap();

        assert_eq!(open.withdrawal, None);
        assert_eq!(
            open.earlier[0].withdrawal.as_ref().unwrap().reason,
            "Merged without it"
        );
        let now = snapshot(&repo).unwrap();
        assert_eq!((now.waiting_count, now.withdrawn.len()), (1, 0));
        let told = pending_deliveries(&repo).unwrap();
        assert_eq!(told.len(), 2, "the session that went on, and the PM");
        assert!(told
            .iter()
            .all(|told| told.message.contains("decides this after all")));
        let error = withdraw(&repo, &item.id, gone, "#12", "Again", AnsweredBy::Pm)
            .unwrap_err()
            .to_string();
        assert!(error.contains("waits for their answer"), "{error}");
        withdraw(
            &repo,
            &item.id,
            GonePremise::IssueClosed,
            "#1",
            "Done",
            AnsweredBy::Pm,
        )
        .unwrap();
    }

    /// Issue #9172: the queue's own notices are told apart from words around
    /// them, and an answer handed to the PM is known as one.
    #[test]
    fn a_notice_is_known_as_a_whole_and_the_pm_hears_nothing_of_its_own_act() {
        let (_home, _guard, repo) = scoped();
        let asked = |target| {
            let mut asked = registration(1, "technical", target, "s1");
            asked.question = Some("Which one?\nBoth work.".into());
            let id = register(&repo, &asked).unwrap().item.id;
            update(&repo, |queue| {
                let item = queue.items.iter_mut().find(|item| item.id == id).unwrap();
                add_waiter(item, Waiter::Pm);
                Ok(((), true))
            })
            .unwrap();
            id
        };
        let told = |id: &str| -> Vec<(Waiter, String)> {
            pending_deliveries(&repo)
                .unwrap()
                .into_iter()
                .filter(|told| told.decision_id == id)
                .map(|told| (told.waiter, told.message))
                .collect()
        };
        let gone = GonePremise::Expired;
        let by_pm = asked("a");
        withdraw(&repo, &by_pm, gone, "Dec 24", "Late", AnsweredBy::Pm).unwrap();
        let by_hand = asked("b");
        withdraw(&repo, &by_hand, gone, "Dec 24", "Late", AnsweredBy::Cli).unwrap();
        let closed = asked("c");
        answer(&repo, &closed, "The first", AnsweredBy::Pm).unwrap();
        assert_eq!(told(&by_pm).len(), 1, "only the session that waited");
        assert_eq!(told(&closed).len(), 1, "only the session that waited");
        assert_eq!(told(&by_hand).len(), 2, "the PM did not do this itself");

        let product = register(&repo, &registration(1, "product", "storage", "s1"))
            .unwrap()
            .item
            .id;
        answer(&repo, &product, "1. Yes", AnsweredBy::User).unwrap();
        let answered = told(&product)[0].1.clone();
        reopen(&repo, &product).unwrap();
        for notice in [
            told(&by_pm)[0].1.clone(),
            told(&closed)[0].1.clone(),
            answered,
            told(&product)[0].1.clone(),
        ] {
            assert_eq!(notice_length(&notice), Some(notice.len()), "{notice}");
            let more = format!("{notice}\nPlease explain");
            assert_eq!(notice_length(&more), Some(notice.len()));
            assert_eq!(notice_length(&notice[..notice.len() - 1]), None);
            assert_eq!(notice_length(&format!("Look: {notice}")), None);
        }

        let mine = asked("d");
        answer(&repo, &mine, "The second", AnsweredBy::User).unwrap();
        let words = &told(&mine)
            .into_iter()
            .find(|(waiter, _)| *waiter == Waiter::Pm)
            .unwrap()
            .1;
        assert_eq!(notice_length(words), None, "a person's own words");
        let project = crate::paths::gwt_project_dir_for_repo_path(&repo);
        assert!(is_answer_to_the_pm(&project, words).unwrap());
        for other in [format!("{words}!"), "Answer to \"x\": y".into()] {
            assert!(!is_answer_to_the_pm(&project, &other).unwrap(), "{other}");
        }
    }

    #[test]
    fn answer_creates_a_pending_delivery_for_every_waiter_until_delivered() {
        let (_home, _guard, repo) = scoped();
        let item = register(&repo, &registration(7742, "product", "storage", "s1"))
            .unwrap()
            .item;
        attach(&repo, &item.id, "s2").unwrap();
        attach(&repo, &item.id, "s2").unwrap();
        assert!(pending_deliveries(&repo).unwrap().is_empty());
        assert!(answer(&repo, &item.id, "  ", AnsweredBy::User).is_err());
        let answered = answer(&repo, &item.id, "1. Keep JSON", AnsweredBy::User).unwrap();
        assert_eq!(answered.status, DecisionStatus::Answered);
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 0);
        let pending = pending_deliveries(&repo).unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending[0].message.contains("1. Keep JSON"));
        assert!(pending[0].message.contains("answered by the user"));
        assert!(pending[0].message.contains("Issue #7742"));
        mark_delivered(&repo, &item.id, &pending[0].waiter, pending[0].news).unwrap();
        let remaining = pending_deliveries(&repo).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(
            remaining[0].waiter,
            Waiter::Session {
                session_id: "s2".into()
            }
        );
        // An answered decision cannot be answered or deferred again.
        assert!(answer(&repo, &item.id, "again", AnsweredBy::Pm).is_err());
        assert!(defer(&repo, &item.id).is_err());
        // A late attach reads the recorded answer instead of waiting forever.
        let late = attach(&repo, &item.id, "s3").unwrap();
        assert_eq!(late.answer.unwrap().text, "1. Keep JSON");
        assert_eq!(late.waiters.len(), 2);
    }

    #[test]
    fn merged_decisions_resume_their_waiters_with_the_target_answer() {
        let (_home, _guard, repo) = scoped();
        let kept = register(&repo, &registration(7742, "scope", "storage", "s1"))
            .unwrap()
            .item;
        let bundled = register(&repo, &registration(7742, "scope", "persistence", "s2"))
            .unwrap()
            .item;
        assert!(merge(&repo, &kept.id, &[]).is_err());
        assert!(merge(&repo, &kept.id, std::slice::from_ref(&kept.id)).is_err());
        assert!(merge(&repo, &kept.id, &["missing".into()]).is_err());
        let merged = merge(&repo, &kept.id, std::slice::from_ref(&bundled.id)).unwrap();
        assert_eq!(merged.waiters.len(), 2);
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 1);
        // Attaching to the bundled decision lands on the one that is answered.
        assert_eq!(attach(&repo, &bundled.id, "s3").unwrap().id, kept.id);
        answer(&repo, &kept.id, "Keep it", AnsweredBy::Pm).unwrap();
        let pending = pending_deliveries(&repo).unwrap();
        assert_eq!(pending.len(), 3);
        assert!(pending
            .iter()
            .all(|delivery| delivery.decision_id == kept.id));
        assert!(pending[0].message.contains("answered by the PM"));
        assert!(answer(&repo, &bundled.id, "late", AnsweredBy::User)
            .unwrap_err()
            .to_string()
            .contains("merged"));
    }

    #[test]
    fn deferring_moves_the_decision_to_the_tail_without_changing_the_count() {
        let (_home, _guard, repo) = scoped();
        let ids: Vec<String> = ["a", "b", "c"]
            .iter()
            .map(|target| {
                register(&repo, &registration(7742, "product", target, "s1"))
                    .unwrap()
                    .item
                    .id
            })
            .collect();
        let order = |repo: &Path| -> Vec<String> {
            snapshot(repo)
                .unwrap()
                .items
                .into_iter()
                .map(|item| item.id)
                .collect()
        };
        // Newest first.
        assert_eq!(
            order(&repo),
            [ids[2].as_str(), ids[1].as_str(), ids[0].as_str()]
        );
        defer(&repo, &ids[2]).unwrap();
        assert_eq!(
            order(&repo),
            [ids[1].as_str(), ids[0].as_str(), ids[2].as_str()]
        );
        defer(&repo, &ids[1]).unwrap();
        assert_eq!(
            order(&repo),
            [ids[0].as_str(), ids[2].as_str(), ids[1].as_str()]
        );
        let queue = snapshot(&repo).unwrap();
        assert_eq!(queue.waiting_count, 3);
        assert!(queue.items[1].deferred_seq.is_some());
        assert!(defer(&repo, "missing").is_err());
    }

    /// The `decision-queue` spec, FR-020 to FR-025, AC-011 to AC-015.
    #[test]
    fn a_decision_whose_premise_is_gone_is_withdrawn_and_its_waiters_are_told() {
        let (_home, _guard, repo) = scoped();
        let register = |target: &str, session: &str| {
            let input = registration(7742, "product", target, session);
            register(&repo, &input).unwrap().item.id
        };
        let kept = register("storage", "one");
        let gone = register("format", "two");
        attach(&repo, &gone, "three").unwrap();

        for (subject, reason) in [("", "Merged"), ("PR #1", " ")] {
            assert!(withdraw(
                &repo,
                &gone,
                GonePremise::PrMerged,
                subject,
                reason,
                AnsweredBy::Pm
            )
            .is_err());
        }
        // Only a decision that still stands replaces another one.
        for replacement in ["decision-unknown", gone.as_str()] {
            let refused = withdraw(
                &repo,
                &gone,
                GonePremise::Replaced,
                replacement,
                "Asked anew",
                AnsweredBy::Pm,
            );
            assert!(refused.is_err());
        }
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 2);

        let taken_back = withdraw(
            &repo,
            &gone,
            GonePremise::PrMerged,
            "PR #9",
            "Merged as it was",
            AnsweredBy::Pm,
        )
        .unwrap();
        assert_eq!(taken_back.status, DecisionStatus::Withdrawn);
        assert!(taken_back.answer.is_none() && taken_back.deferred_seq.is_none());
        let queue = snapshot(&repo).unwrap();
        assert_eq!(queue.waiting_count, 1);
        assert_eq!(queue.items[0].id, kept);
        // When, why, what is gone and what the card said stay readable.
        let [record] = queue.withdrawn.as_slice() else {
            panic!("one withdrawn card: {:?}", queue.withdrawn);
        };
        let withdrawal = record.withdrawal.as_ref().unwrap();
        assert_eq!(withdrawal.gone, GonePremise::PrMerged);
        assert_eq!(withdrawal.subject, "PR #9");
        assert_eq!(withdrawal.reason, "Merged as it was");
        assert!(withdrawal.withdrawn_at >= record.created_at);
        assert_eq!(record.question, "Which storage should the queue use?");
        assert_eq!(record.options.len(), 2);

        // Both sessions stop waiting, and neither takes it for an answer.
        let pending = pending_deliveries(&repo).unwrap();
        assert_eq!(pending.len(), 2);
        for delivery in &pending {
            assert!(delivery.message.contains("was withdrawn, not answered"));
            assert!(delivery.message.contains("PR #9"));
            assert!(delivery.message.contains("Merged as it was"));
            mark_delivered(
                &repo,
                &delivery.decision_id,
                &delivery.waiter,
                delivery.news,
            )
            .unwrap();
        }
        assert!(pending_deliveries(&repo).unwrap().is_empty());
        // It is closed: neither an answer nor a second withdrawal follows.
        assert!(answer(&repo, &gone, "Keep JSON", AnsweredBy::User).is_err());
        assert!(withdraw(
            &repo,
            &gone,
            GonePremise::Expired,
            "Dec 24",
            "Late",
            AnsweredBy::Pm
        )
        .is_err());
        // The same topic can be asked again.
        assert_ne!(register("format", "two"), gone);
    }

    /// What was asked and what was said stays readable, the newest first.
    #[test]
    fn a_snapshot_lists_the_latest_answers() {
        let (_home, _guard, repo) = scoped();
        let mut ids = Vec::new();
        for target in ["storage", "format", "ordering"] {
            let input = registration(7742, "product", target, "one");
            ids.push(register(&repo, &input).unwrap().item.id);
        }
        assert!(snapshot(&repo).unwrap().answered.is_empty());
        answer(&repo, &ids[1], "1. Keep JSON", AnsweredBy::User).unwrap();
        answer(&repo, &ids[0], "Ask me in January", AnsweredBy::User).unwrap();
        let queue = snapshot(&repo).unwrap();
        assert_eq!(queue.waiting_count, 1);
        let said: Vec<_> = queue
            .answered
            .iter()
            .map(|card| (card.id.as_str(), card.answer.text.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                (ids[0].as_str(), "Ask me in January"),
                (ids[1].as_str(), "1. Keep JSON")
            ]
        );
        assert_eq!(queue.answered[0].issue, Some(7742));
        // Neither a card that was taken back nor one the PM closes is an answer
        // of the user's.
        withdraw(
            &repo,
            &ids[2],
            GonePremise::Expired,
            "Dec 24",
            "Late",
            AnsweredBy::Pm,
        )
        .unwrap();
        let technical = registration(7742, "technical", "cache", "one");
        let technical = register(&repo, &technical).unwrap().item.id;
        answer(&repo, &technical, "In memory", AnsweredBy::Pm).unwrap();
        assert_eq!(snapshot(&repo).unwrap().answered.len(), 2);
    }

    /// multi-agent-discussion-mode FR-055: an answer waits to be written down
    /// until the PM or a session that waited for it says where it stands.
    #[test]
    fn an_answer_waits_until_someone_says_where_it_is_written() {
        let (_home, _guard, repo) = scoped();
        let place = |text: &str| RecordOutcome::Place(text.into());
        let ask = |kind: &str, target: &str| {
            let input = registration(7742, kind, target, "one");
            register(&repo, &input).unwrap().item.id
        };
        let (storage, format) = (ask("product", "storage"), ask("scope", "format"));
        assert!(record(&repo, &storage, place("#7742"), None).is_err());
        answer(&repo, &storage, "1. Keep JSON", AnsweredBy::User).unwrap();
        answer(&repo, &format, "2. Move to SQLite", AnsweredBy::User).unwrap();
        // None of these says what the product should be.
        let technical = ask("technical", "cache");
        answer(&repo, &technical, "In memory", AnsweredBy::Pm).unwrap();
        let kept = register_pm_ratification(&repo, "queue.reorder", "Moved #3 up", run("a", true))
            .unwrap();
        answer(
            &repo,
            &kept.id,
            PM_RATIFICATION_OPTIONS[0],
            AnsweredBy::User,
        )
        .unwrap();
        let once = register_operation_confirmation(&repo, &confirmed_scope(), "- 12", "why", None);
        answer(
            &repo,
            &once.unwrap().id,
            APPROVE_OPERATION,
            AnsweredBy::User,
        )
        .unwrap();

        assert_eq!(snapshot(&repo).unwrap().unrecorded_count, 2);
        let waiting: Vec<_> = unrecorded(&repo).unwrap();
        assert_eq!(waiting.len(), 2);
        let told = pending_deliveries(&repo).unwrap();
        let asks = |id: &str| {
            told.iter()
                .any(|news| news.decision_id == id && news.message.contains("`decision.record`"))
        };
        assert!(asks(&storage) && !asks(&technical));

        for refused in [
            record(&repo, &storage, place("#7742"), Some(&|id| id == "two")),
            record(&repo, &storage, place("  "), None),
            record(&repo, &storage, place("a\nb"), None),
        ] {
            assert!(refused.is_err());
        }
        record(&repo, &storage, place("#7742"), Some(&|id| id == "one")).unwrap();
        let why = RecordOutcome::Unneeded("The spec says so already".into());
        record(&repo, &format, why.clone(), None).unwrap();
        let queue = snapshot(&repo).unwrap();
        assert_eq!(queue.unrecorded_count, 0);
        let row = |id: &str| queue.answered.iter().find(|row| row.id == id).unwrap();
        assert_eq!(row(&format).record.as_ref().unwrap().outcome, why);
        assert!(!row(&storage).waits_for_record);

        // A new answer to the same question is written down again.
        reopen(&repo, &storage).unwrap();
        answer(&repo, &storage, "2. Move to SQLite", AnsweredBy::User).unwrap();
        assert_eq!(snapshot(&repo).unwrap().unrecorded_count, 1);
        let earlier = shown(&repo, &storage).earlier.remove(0);
        assert_eq!(earlier.record.unwrap().outcome, place("#7742"));
    }

    /// Answers from before gwt asked where they are written wait for nothing.
    #[test]
    fn an_older_answer_is_not_reported_as_unwritten() {
        let (_home, _guard, repo) = scoped();
        let input = registration(7742, "product", "storage", "one");
        let id = register(&repo, &input).unwrap().item.id;
        answer(&repo, &id, "1. Keep JSON", AnsweredBy::User).unwrap();
        let path = queue_path(&repo);
        let saved = fs::read_to_string(&path).unwrap();
        let older = saved.replace("\"needs_record\": true,", "");
        assert_ne!(saved, older);
        fs::write(&path, older).unwrap();
        let queue = snapshot(&repo).unwrap();
        assert_eq!((queue.answered.len(), queue.unrecorded_count), (1, 0));
        assert!(!queue.answered[0].waits_for_record);
    }

    /// pm-conversation-home FR-051: every earlier answer can be reached.
    #[test]
    fn earlier_answers_are_found_by_their_words_and_their_issue() {
        let (_home, _guard, repo) = scoped();
        for number in 1..=25_u64 {
            let mut input = registration(number, "product", "storage", "one");
            input.question = Some(format!("Which Format does export {number} use?"));
            let id = register(&repo, &input).unwrap().item.id;
            answer(&repo, &id, &format!("Plan {number}"), AnsweredBy::User).unwrap();
        }
        let find = |words: &str, limit: usize| {
            let search = AnswerSearch {
                words: words.into(),
                limit,
            };
            let queue = snapshot_with_answers(&repo, &search).unwrap();
            let issues: Vec<_> = queue.answered.iter().filter_map(|row| row.issue).collect();
            (queue.answered_count, issues)
        };
        assert_eq!(snapshot(&repo).unwrap().answered.len(), SHOWN_ANSWERED);
        let (count, all) = find("", 40);
        assert_eq!((count, all.len(), all[0], all[24]), (25, 25, 25, 1));
        assert_eq!(find("#3", 20), (1, vec![3]));
        assert_eq!(find("format PLAN 13", 20), (1, vec![13]));
        assert_eq!(find("nothing like it", 20), (0, vec![]));
    }

    #[test]
    fn an_option_says_in_one_line_what_it_changes() {
        let (_home, _guard, repo) = scoped();
        let mut input = registration(7742, "product", "storage", "one");
        input.option_effects = vec!["Nothing moves".into()];
        assert!(super::register(&repo, &input).is_err());
        input.option_effects.push("Saved data is converted".into());
        let item = super::register(&repo, &input).unwrap().item;
        assert_eq!(
            item.option_effects,
            ["Nothing moves", "Saved data is converted"]
        );
    }

    #[test]
    fn unanswered_pm_report_decisions_are_bridged_once_and_stay_answerable() {
        let (_home, _guard, repo) = scoped();
        sync_pm_report_decisions(&repo).unwrap();
        assert!(!queue_path(&repo).exists());
        let legacy = pm_report::post_report(
            &repo,
            PmReportKind::Decision,
            "Keep the existing terminal?\nDetails follow.",
            None,
        )
        .unwrap();
        pm_report::post_report(&repo, PmReportKind::Progress, "Not a decision", None).unwrap();
        sync_pm_report_decisions(&repo).unwrap();
        sync_pm_report_decisions(&repo).unwrap();
        let queue = snapshot(&repo).unwrap();
        assert_eq!(queue.waiting_count, 1);
        let item = &queue.items[0];
        assert_eq!(item.kind, DecisionKind::PmDecision);
        assert_eq!(item.source_report_id.as_deref(), Some(legacy.id.as_str()));
        assert_eq!(item.question, "Keep the existing terminal?");
        assert_eq!(item.created_at, legacy.created_at);
        assert_eq!(item.waiters, [Waiter::Pm]);
        // Answering reaches whichever PM is registered, in the reply wording
        // the PM already understands.
        answer(&repo, &item.id, "1. Yes", AnsweredBy::User).unwrap();
        let pending = pending_deliveries(&repo).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].waiter, Waiter::Pm);
        assert_eq!(
            pending[0].message,
            "Answer to \"Keep the existing terminal?\": 1. Yes"
        );
        // The answered report is never imported a second time.
        sync_pm_report_decisions(&repo).unwrap();
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 0);
    }

    #[test]
    fn typed_pm_decisions_keep_their_packet_and_withdraw_when_resolved() {
        use crate::pm_report::*;
        let (_home, _guard, repo) = scoped();
        let submission = |request: &str, revision: u64, status: ReportStatus| Submission {
            schema_version: 1,
            request_id: request.into(),
            events: vec![ReportEvent {
                episode_id: "episode".into(),
                event_id: "event".into(),
                expected_revision: revision,
                kind: PmReportKind::Decision,
                state: MaterialState {
                    status,
                    severity: ReportSeverity::NeedsHuman,
                    impact: ReportImpact::Project,
                    action: Some(ReportAction {
                        id: "decide".into(),
                        kind: ReportActionKind::Decide,
                        deadline: None,
                    }),
                    milestone_id: None,
                },
                summary: ReportSummary {
                    result: "Release is ready".into(),
                    impact: Some("Blocks the release".into()),
                    owner: Some("PM".into()),
                    next_action: None,
                    decision: Some(ReportDecision {
                        question: "Ship today?".into(),
                        recommendation: "Ship".into(),
                        reason: "All checks pass".into(),
                        options: vec!["Ship".into(), "Wait".into()],
                    }),
                },
                details: "Details".into(),
                refs: Vec::new(),
                observed_at: None,
            }],
            digest: None,
        };
        post_submission(&repo, &submission("r1", 0, ReportStatus::Waiting)).unwrap();
        sync_pm_report_decisions(&repo).unwrap();
        let queue = snapshot(&repo).unwrap();
        assert_eq!(queue.waiting_count, 1);
        let item = &queue.items[0];
        assert_eq!(item.question, "Ship today?");
        assert_eq!(item.options, ["Ship", "Wait"]);
        assert_eq!(item.recommendation.as_deref(), Some("Ship"));
        assert_eq!(item.impact.as_deref(), Some("Blocks the release"));
        assert_eq!(item.detail_text, None);
        post_submission(&repo, &submission("r2", 1, ReportStatus::Resolved)).unwrap();
        sync_pm_report_decisions(&repo).unwrap();
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 0);
        let closed = &list(&repo, None, true).unwrap()[0];
        assert_eq!(closed.status, DecisionStatus::Withdrawn);
        assert_eq!(
            closed.withdrawal.as_ref().map(|record| record.gone),
            Some(GonePremise::ReportClosed)
        );
        // The PM closed its own report; it needs no message about that.
        assert!(pending_deliveries(&repo).unwrap().is_empty());
    }

    /// As if it had been asked that long ago.
    fn asked_days_ago(repo: &Path, id: &str, days: i64) {
        let then = UtcTimestamp::now().timestamp() - days * DAY_SECS - 60;
        update(repo, |queue| {
            let item = queue.items.iter_mut().find(|item| item.id == id).unwrap();
            item.created_at = UtcTimestamp::from_unix_seconds(then).unwrap();
            Ok(((), true))
        })
        .unwrap();
    }

    /// FR-036, AC-026.
    #[test]
    fn an_old_question_stands_behind_the_newer_ones_and_is_told_to_the_pm_twice() {
        let (_home, _guard, repo) = scoped();
        let ask = |target: &str| {
            let input = registration(7742, "product", target, "one");
            register(&repo, &input).unwrap().item.id
        };
        let old = ask("asked in November");
        let deferred = ask("put off");
        defer(&repo, &deferred).unwrap();
        let new = ask("asked today");
        let approval = register_operation_confirmation(
            &repo,
            &OperationScope {
                operation: "project.settings.set".into(),
                params_sha256: "a".into(),
            },
            "{}",
            "It changes a setting.",
            None,
        );
        let approval = approval.unwrap().id;
        for id in [&old, &approval] {
            asked_days_ago(&repo, id, 4);
        }

        let shown = snapshot(&repo).unwrap();
        let order: Vec<_> = shown.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(order, [&new, &approval, &deferred, &old]);
        assert_eq!(shown.waiting_count, 4);
        let ages: Vec<_> = shown.items.iter().map(|item| item.asked_days_ago).collect();
        assert_eq!(ages, [None, None, None, Some(4)]);
        // It is said, never stored.
        let stored = fs::read_to_string(queue_path(&repo)).unwrap();
        assert!(!stored.contains("asked_days_ago"), "{stored}");

        let told = |id: &str| -> Option<String> {
            let items = list(&repo, None, false).unwrap();
            let item = items.iter().find(|item| item.id == id).unwrap();
            item.got_old(UtcTimestamp::now())
        };
        for (days, times) in [
            (2, None),
            (3, Some(1)),
            (9, Some(1)),
            (10, Some(2)),
            (99, Some(2)),
        ] {
            asked_days_ago(&repo, &old, days);
            asked_days_ago(&repo, &approval, days);
            assert_eq!(told(&old), times.map(|times| format!("{old}:{times}")));
            assert_eq!(told(&approval), None);
        }

        // Its time has passed: no answer, and nothing it asked about is allowed.
        let expire = |subject: &str| {
            let (gone, by) = (GonePremise::Expired, AnsweredBy::Pm);
            withdraw(&repo, &old, gone, subject, "That release is out.", by)
        };
        expire("v9.187.0").unwrap();
        let [notice] = &pending_deliveries(&repo).unwrap()[..] else {
            panic!("the agent that waits is told");
        };
        assert!(
            notice.message.contains("That is no answer"),
            "{}",
            notice.message
        );
        assert_eq!(notice_length(&notice.message), Some(notice.message.len()));
        // The user decides it all the same: neither the PM nor its age matters.
        reopen(&repo, &old).unwrap();
        expire("v9.188.0").expect_err("a later day is no new reason");
        update(&repo, |queue| {
            let item = queue.items.iter_mut().find(|item| item.id == old).unwrap();
            let then = UtcTimestamp::now().timestamp() - 20 * DAY_SECS;
            item.earlier[0].reopened_at = UtcTimestamp::from_unix_seconds(then).unwrap();
            Ok(((), true))
        })
        .unwrap();
        assert_eq!(told(&old), None);
        let items = snapshot(&repo).unwrap().items;
        assert_eq!(items.last().unwrap().asked_days_ago, Some(20));
        answer(&repo, &old, "1. Keep JSON", AnsweredBy::User).unwrap();
    }

    /// FR-037, AC-027.
    #[test]
    fn a_question_nobody_could_understand_goes_back_twice_and_is_then_asked() {
        let (_home, _guard, repo) = scoped();
        let thin = |session: &str, target: &str| Registration {
            reason: None,
            ask_for_the_whole: true,
            ..registration(7742, "product", target, session)
        };
        let whole = |session: &str, target: &str| Registration {
            option_effects: vec!["Nothing changes".into(), "It moves".into()],
            reason: Some("The next version waits for it.".into()),
            ..thin(session, target)
        };
        for session in ["one", "one", "two"] {
            let refused = register(&repo, &thin(session, "storage")).unwrap_err();
            let refused = refused.to_string();
            assert!(refused.contains("reason (why"), "{refused}");
            assert!(refused.contains("option_effects (what"), "{refused}");
        }
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 0);
        let asked = register(&repo, &thin("one", "storage")).unwrap();
        assert!(asked.created, "one that never arrives is the worst");
        // The same question again waits with it, whatever it lacks.
        assert!(!register(&repo, &thin("two", "storage")).unwrap().created);
        // Counted in a row: a whole one between them starts anew.
        register(&repo, &whole("two", "format")).unwrap();
        register(&repo, &thin("two", "name")).unwrap_err();
        register(&repo, &thin("two", "name")).unwrap_err();
        assert!(register(&repo, &thin("two", "name")).unwrap().created);
        // What the PM closes itself, and gwt's own questions, are not held up.
        let technical = Registration {
            kind: Some("technical".into()),
            ..thin("three", "format")
        };
        assert!(register(&repo, &technical).unwrap().created);
        // One from before this opens and is answered as ever.
        let before = registration(7742, "product", "older", "four");
        let before = register(&repo, &before).unwrap().item;
        assert!(before.option_effects.is_empty());
        answer(&repo, &before.id, "1. Keep JSON", AnsweredBy::User).unwrap();
    }

    /// FR-038, AC-028.
    #[test]
    fn gwt_takes_back_what_nobody_has_to_decide() {
        let (_home, _guard, repo) = scoped();
        let card = |target: &str, question: &str| {
            register_owner_decision(
                &repo,
                &OwnerDecision {
                    target,
                    question,
                    materials: "Nothing was sent.",
                    options: &["Send", "Keep it"],
                    reason: "It could not be sent.",
                },
                false,
            )
            .unwrap()
            .id
        };
        let own = card("feedback:1", WITHHELD_REPORT_QUESTION);
        let consent = card("feedback:2", "Send this feedback report?");
        let report = |days: i64, options: &[&str]| {
            let then = UtcTimestamp::now().timestamp() - days * DAY_SECS - 60;
            let mut item = new_item(
                DecisionKind::PmDecision,
                format!("pm-report:{days}-{}", options.len()),
                "Waiting for: a machine".into(),
                String::new(),
            );
            item.source_report_id = Some(format!("{days}-{}", options.len()));
            item.options = options.iter().map(|option| (*option).to_string()).collect();
            item.created_at = UtcTimestamp::from_unix_seconds(then).unwrap();
            item.waiters.push(Waiter::Pm);
            let id = item.id.clone();
            update(&repo, |queue| {
                queue.items.push(item);
                Ok(((), true))
            })
            .unwrap();
            id
        };
        let told_long_ago = report(50, &[]);
        let asked_long_ago = report(50, &["Yes", "No"]);
        let told_now = report(1, &[]);

        sync_pm_report_decisions(&repo).unwrap();
        let waits = || {
            let items = list(&repo, None, false).unwrap().into_iter();
            items.map(|item| item.id).collect::<Vec<_>>()
        };
        assert_eq!(waits(), [&*consent, &*asked_long_ago, &*told_now]);
        let taken_back = snapshot(&repo).unwrap().withdrawn;
        assert_eq!(taken_back.len(), 2);
        assert!(pending_deliveries(&repo).unwrap().is_empty());
        // What the user takes up again stays.
        for id in [&own, &told_long_ago] {
            reopen(&repo, id).unwrap();
        }
        sync_pm_report_decisions(&repo).unwrap();
        assert_eq!(waits().len(), 5);
    }

    #[test]
    fn a_start_question_is_answered_only_by_the_user_and_replaced_when_it_changes() {
        let (_home, _guard, repo) = scoped();
        let ask = |digest: &str| {
            let scope = OperationScope {
                operation: "start".into(),
                params_sha256: digest.into(),
            };
            register_start_question(
                &repo,
                &StartQuestion {
                    scope: &scope,
                    issue: Some(7),
                    target: "First order",
                    question: "Start in this order?",
                    materials: "#7 first",
                    options: &["Start", "Change it"],
                    reason: "Nothing starts until you answer.",
                },
            )
            .unwrap()
        };
        let first = ask("a");
        assert_eq!(ask("a").id, first.id);
        let changed = ask("b");
        let old = list(&repo, None, true)
            .unwrap()
            .into_iter()
            .find(|item| item.id == first.id)
            .unwrap();
        assert_eq!(old.status, DecisionStatus::Withdrawn);
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 1);
        assert_eq!(
            start_answers(&repo, "start").unwrap()[0].1,
            StartAnswer::Waiting
        );
        assert!(start_answers(&repo, "other").unwrap().is_empty());

        answer(&repo, &changed.id, "Start", AnsweredBy::Cli).unwrap();
        assert!(start_answers(&repo, "start").unwrap().is_empty());
        answer(&repo, &ask("b").id, "Later", AnsweredBy::User).unwrap();
        assert_eq!(
            start_answers(&repo, "start").unwrap()[0].1,
            StartAnswer::Other {
                text: "Later".into()
            }
        );
        // The screens send a pressed option with its number in front.
        for pressed in ["Start", "1. Start"] {
            answer(&repo, &ask("b").id, pressed, AnsweredBy::User).unwrap();
            assert!(matches!(
                start_answers(&repo, "start").unwrap()[0].1,
                StartAnswer::Agreed { .. }
            ));
        }
        answer(&repo, &ask("b").id, "2. Start", AnsweredBy::User).unwrap();
        assert!(matches!(
            start_answers(&repo, "start").unwrap()[0].1,
            StartAnswer::Other { .. }
        ));
    }

    #[test]
    fn a_question_for_the_user_is_not_bundled_into_one_the_pm_closes() {
        let (_home, _guard, repo) = scoped();
        let product = register(&repo, &registration(7742, "product", "storage", "s1"))
            .unwrap()
            .item
            .id;
        let technical = register(&repo, &registration(7742, "technical", "cache", "s2"))
            .unwrap()
            .item
            .id;
        assert!(merge(&repo, &technical, std::slice::from_ref(&product)).is_err());
        assert_eq!(snapshot(&repo).unwrap().waiting_count, 1);
        merge(&repo, &product, &[technical]).unwrap();
        let answered = answer(&repo, &product, "Keep JSON", AnsweredBy::User).unwrap();
        assert_eq!(answered.waiters.len(), 2, "both sessions get the answer");
    }

    /// FR-024: a card the PM replaces leaves no session waiting on it.
    #[test]
    fn a_session_waiting_on_a_replaced_start_question_is_told() {
        let (_home, _guard, repo) = scoped();
        let ask = |digest: &str| {
            let scope = OperationScope {
                operation: "start".into(),
                params_sha256: digest.into(),
            };
            register_start_question(
                &repo,
                &StartQuestion {
                    scope: &scope,
                    issue: Some(7),
                    target: "First order",
                    question: "Start in this order?",
                    materials: "#7 first",
                    options: &["Start", "Change it"],
                    reason: "Nothing starts until you answer.",
                },
            )
            .unwrap()
        };
        attach(&repo, &ask("a").id, "s1").unwrap();
        ask("b");
        let pending = pending_deliveries(&repo).unwrap();
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert!(format!("{pending:?}").contains("s1"), "{pending:?}");
    }

    #[test]
    fn an_unreadable_queue_is_reported_instead_of_being_replaced() {
        let (_home, _guard, repo) = scoped();
        register(&repo, &registration(7742, "product", "storage", "s1")).unwrap();
        let path = queue_path(&repo);
        fs::write(&path, "{ not json").unwrap();
        assert!(snapshot(&repo).is_err());
        assert!(register(&repo, &registration(7742, "product", "other", "s1")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
        fs::write(&path, r#"{"schema_version":99}"#).unwrap();
        assert!(snapshot(&repo)
            .unwrap_err()
            .to_string()
            .contains("not supported"));
    }
}
