//! Reports a person writes and reviews at the GUI (SPEC bug-report-sheet).
//!
//! Everything here answers one `bug_report` request. Only `Send` and `Resend`
//! write to GitHub, and both compare the digest of the text the person saw
//! with the text about to be published.

use super::*;
use gwt_core::feedback::{requires_approval, FeedbackAuthor, FeedbackOutcome, FeedbackStage};
use gwt_github::{client::ApiError, IssueNumber};
use serde::{Deserialize, Serialize};
use std::ops::Deref;

const HISTORY_LIMIT: usize = 100;
const ERROR_WINDOW_HOURS: i64 = 24;
/// GitHub refuses longer Issue bodies (65,536 characters).
const BODY_LIMIT: usize = 60_000;
const UPSTREAM_ISSUES: &str = "https://github.com/akiojin/gwt/issues";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BugReportRequest {
    /// The history, and the newest error a report could carry.
    Open,
    /// The public text of a draft. Stores and sends nothing.
    Preview { draft: BugReportDraft },
    /// Publish the draft whose public text has this digest.
    Send {
        draft: BugReportDraft,
        digest: String,
    },
    /// The public text of a stored report.
    Show { report_id: String },
    /// Publish a stored report that did not leave this machine.
    Resend { report_id: String, digest: String },
    /// Look for a report whose arrival is unknown. Reads only.
    Check { report_id: String },
    /// Ask what became of a report that was sent. Reads only.
    Follow { report_id: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BugReportDraft {
    /// Chosen by the first preview and kept until the draft is sent.
    #[serde(default)]
    pub report_id: Option<String>,
    pub text: String,
    /// The error text of the screen that opened the sheet.
    #[serde(default)]
    pub error_message: Option<String>,
    /// Otherwise an error of this project from the ledger.
    #[serde(default)]
    pub error_record_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum BugReportReply {
    Opened {
        last_error: Option<LastError>,
        /// Whether agents' reports leave without asking now. `None`: unreadable.
        automatic: Option<bool>,
        reports: Vec<BugReportSummary>,
    },
    Preview {
        text: PublicText,
        /// The text differs from the one the person had read; nothing was sent.
        changed: bool,
    },
    Report {
        text: PublicText,
        can_send: bool,
        changed: bool,
    },
    Finished {
        report_id: String,
        reports: Vec<BugReportSummary>,
    },
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastError {
    pub record_id: String,
    pub message: String,
    pub recorded_at: UtcTimestamp,
}

/// All of what GitHub gets: `title` and `body`. The rest explains them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PublicText {
    pub report_id: String,
    pub title: String,
    pub body: String,
    pub digest: String,
    pub what: String,
    pub error: String,
    pub gwt_version: String,
    pub os: String,
    pub removed: Vec<&'static str>,
    pub masked_percent: usize,
    pub unreadable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BugReportSummary {
    pub id: String,
    pub title: String,
    pub created_at: UtcTimestamp,
    pub author: ReportAuthor,
    pub state: ReportState,
    pub reason: Option<String>,
    pub issue_number: Option<u64>,
    pub issue_url: Option<String>,
    /// What became of it, once someone asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ReportOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportOutcome {
    #[serde(flatten)]
    pub found: FeedbackOutcome,
    /// Whether the gwt that runs now is that version or a newer one.
    pub installed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportAuthor {
    User,
    Agent,
    /// Left this machine without anyone being asked.
    Automatic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportState {
    Sent,
    Sending,
    NotSent,
    /// The user chose to keep it on this machine.
    Kept,
    /// Waits for the user's answer in Decisions.
    Waiting,
    Uncertain,
}

/// Answers a request of the project at `root`. Blocks on GitHub for the
/// actions that need it, so callers run it off the event loop.
pub fn answer(root: &Path, request: BugReportRequest) -> BugReportReply {
    answer_with(root, request, |deadline| {
        gwt_github::client::http::HttpIssueClient::from_owner_environment_with_deadline(
            "akiojin", "gwt", deadline,
        )
        .map(Box::new)
    })
}

fn answer_with<C: Deref<Target: OwnerRepositoryClient + Sized>>(
    root: &Path,
    request: BugReportRequest,
    connect: impl Fn(&ResolutionDeadline) -> Result<C, ApiError>,
) -> BugReportReply {
    let store =
        FeedbackStore::new(gwt_core::paths::gwt_project_dir_for_repo_path(root).join("feedback"));
    let answered = match request {
        BugReportRequest::Open => Ok(BugReportReply::Opened {
            last_error: last_error(root),
            automatic: auto_policy(root).ok(),
            reports: history(&store, root),
        }),
        BugReportRequest::Preview { draft } => {
            written(root, draft, light_context(root)).map(|record| BugReportReply::Preview {
                text: public_text(&record.public_snapshot()),
                changed: false,
            })
        }
        BugReportRequest::Send { draft, digest } => send(&store, root, draft, &digest, &connect),
        BugReportRequest::Show { report_id } => show(&store, &report_id),
        BugReportRequest::Resend { report_id, digest } => {
            resend(&store, root, &report_id, &digest, &connect)
        }
        BugReportRequest::Check { report_id } => check(&store, root, &report_id, &connect),
        BugReportRequest::Follow { report_id } => follow(&store, root, &report_id, &connect),
    };
    answered.unwrap_or_else(|error| BugReportReply::Failed {
        reason: error.to_string(),
    })
}

fn light_context(root: &Path) -> FeedbackContext {
    // The count is local evidence only; a preview does not read every session.
    context_with(root, 0)
}

fn recent_errors() -> Vec<gwt_core::error_ledger::ErrorRecord> {
    let since = UtcTimestamp::now() - time::Duration::hours(ERROR_WINDOW_HOURS);
    gwt_core::error_ledger::list_since(Some(since)).unwrap_or_default()
}

fn belongs_to(record: &gwt_core::error_ledger::ErrorRecord, root: &Path) -> bool {
    record
        .target
        .project_root
        .as_deref()
        .is_some_and(|path| Path::new(path) == root)
}

fn last_error(root: &Path) -> Option<LastError> {
    recent_errors()
        .into_iter()
        .rev()
        .find(|record| belongs_to(record, root) && !record.message.trim().is_empty())
        .map(|record| LastError {
            record_id: record.id,
            message: record.message,
            recorded_at: record.recorded_at,
        })
}

fn written(
    root: &Path,
    draft: BugReportDraft,
    context: FeedbackContext,
) -> io::Result<FeedbackRecord> {
    let text = draft.text.trim();
    if text.is_empty() {
        return Err(io::Error::other("Write what happened first."));
    }
    let id = match draft.report_id {
        Some(id) => uuid::Uuid::parse_str(&id)
            .map_err(|_| io::Error::other("This report has an unusable number. Start a new one."))?
            .to_string(),
        None => uuid::Uuid::new_v4().to_string(),
    };
    let refusal = match (&draft.error_message, &draft.error_record_id) {
        (Some(message), _) => message.trim().to_owned(),
        (None, Some(id)) => recent_errors()
            .into_iter()
            .find(|record| record.id == *id && belongs_to(record, root))
            .map(|record| record.message)
            .ok_or_else(|| {
                io::Error::other("The recorded error is no longer available. Leave it out.")
            })?,
        (None, None) => String::new(),
    };
    let record = FeedbackRecord::written_by_user(
        id,
        FeedbackInput {
            title: String::new(),
            kind: FeedbackKind::Bug,
            operation: "gui.bug_report".into(),
            refusal,
            reproduction: text.to_owned(),
            workaround: None,
            body: String::new(),
            error_record_id: draft.error_record_id,
            labels: vec![],
        },
        context,
        UtcTimestamp::now(),
    );
    if record.render_issue().chars().count() > BODY_LIMIT {
        return Err(io::Error::other(
            "This report is longer than GitHub accepts. Shorten what happened.",
        ));
    }
    Ok(record)
}

fn public_text(public: &PublicFeedback) -> PublicText {
    PublicText {
        report_id: public.id.clone(),
        title: public.input.title.clone(),
        body: public.render_issue(),
        digest: public.digest(),
        what: public.input.reproduction.clone(),
        error: public.input.refusal.clone(),
        gwt_version: public.gwt_version.clone(),
        os: public.os.clone(),
        removed: public.removed.clone(),
        masked_percent: public.masked_percent(),
        unreadable: public.may_be_unreadable(),
    }
}

fn automatic_text(snapshot: &SafeAutoSnapshot) -> PublicText {
    PublicText {
        report_id: snapshot.id(),
        title: snapshot.report().title(),
        body: snapshot.render_issue(),
        digest: String::new(),
        what: String::new(),
        error: String::new(),
        gwt_version: String::new(),
        os: String::new(),
        removed: vec![],
        masked_percent: 0,
        unreadable: false,
    }
}

fn finished(store: &FeedbackStore, root: &Path, id: &str) -> BugReportReply {
    BugReportReply::Finished {
        report_id: id.to_owned(),
        reports: history(store, root),
    }
}

fn send<C: Deref<Target: OwnerRepositoryClient + Sized>>(
    store: &FeedbackStore,
    root: &Path,
    draft: BugReportDraft,
    digest: &str,
    connect: &impl Fn(&ResolutionDeadline) -> Result<C, ApiError>,
) -> io::Result<BugReportReply> {
    let record = written(root, draft, context(root))?;
    let public = record.public_snapshot();
    if public.digest() != digest {
        return Ok(BugReportReply::Preview {
            text: public_text(&public),
            changed: true,
        });
    }
    let (record, fresh) = store.submit_reviewed(record)?;
    if fresh {
        deliver(store, &record, digest, connect)?;
    }
    Ok(finished(store, root, &record.id))
}

/// The person's press on the reviewed text is the approval, so the sender
/// asks nobody else. It still refuses a text that changed after the review.
fn deliver<C: Deref<Target: OwnerRepositoryClient + Sized>>(
    store: &FeedbackStore,
    record: &FeedbackRecord,
    digest: &str,
    connect: &impl Fn(&ResolutionDeadline) -> Result<C, ApiError>,
) -> io::Result<FeedbackRecord> {
    process_with(
        store,
        &record.id,
        &record.context.project_root,
        |_| Ok(Some(true)),
        |public| {
            if public.digest() != digest {
                return Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
                    "the report changed after it was reviewed".into(),
                )));
            }
            let deadline = upstream_deadline();
            let client = connect(&deadline).map_err(OwnerMutationError::PreSubmit)?;
            send_to_upstream_with_deadline(&*client, public, &deadline)
        },
    )
}

fn upstream_deadline() -> ResolutionDeadline {
    ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(120))
}

fn can_send(record: &FeedbackRecord) -> bool {
    match record.state {
        FeedbackState::Failed | FeedbackState::Declined => true,
        // gwt stopped between storing the reviewed report and sending it.
        FeedbackState::Queued => record.author == FeedbackAuthor::User,
        _ => false,
    }
}

fn show(store: &FeedbackStore, id: &str) -> io::Result<BugReportReply> {
    Ok(match store.read_entry(id)? {
        StoredFeedback::Manual(record) => BugReportReply::Report {
            text: public_text(&record.public_snapshot()),
            can_send: can_send(&record),
            changed: false,
        },
        StoredFeedback::Auto(record) => BugReportReply::Report {
            text: automatic_text(&record.snapshot),
            can_send: false,
            changed: false,
        },
    })
}

fn busy(error: io::Error) -> io::Error {
    if file_lock_is_busy(&error) {
        io::Error::other("gwt is sending this report now.")
    } else {
        error
    }
}

fn resend<C: Deref<Target: OwnerRepositoryClient + Sized>>(
    store: &FeedbackStore,
    root: &Path,
    id: &str,
    digest: &str,
    connect: &impl Fn(&ResolutionDeadline) -> Result<C, ApiError>,
) -> io::Result<BugReportReply> {
    let record = {
        let _sender = store.try_sender_lock(id).map_err(busy)?;
        let mut record = store.read(id)?;
        if !can_send(&record) {
            return Err(io::Error::other("This report cannot be sent again."));
        }
        let public = record.public_snapshot();
        if public.digest() != digest {
            return Ok(BugReportReply::Report {
                text: public_text(&public),
                can_send: true,
                changed: true,
            });
        }
        record.state = FeedbackState::Queued;
        record.error = None;
        store.save(&record)?;
        record
    };
    deliver(store, &record, digest, connect)?;
    Ok(finished(store, root, id))
}

/// Finds the report's number upstream: in an Issue, or in a comment on the
/// Issue it may have been added to.
fn find_upstream(
    client: &impl OwnerRepositoryClient,
    marker: &str,
    may_hold: impl Fn(&RepositoryIssue) -> bool,
    deadline: &ResolutionDeadline,
) -> Result<Option<u64>, ApiError> {
    let repository = RepositoryIdentity::gwt_upstream();
    let issues = client.list_issues(&repository, deadline)?;
    if let Some(issue) = issues
        .items()
        .iter()
        .find(|issue| issue.body.contains(marker))
    {
        return Ok(Some(issue.number.0));
    }
    for issue in issues
        .items()
        .iter()
        .filter(|issue| issue.kind == RepositoryIssueKind::Plain && may_hold(issue))
    {
        if client
            .list_comments(&repository, issue.number, deadline)?
            .items()
            .iter()
            .any(|comment| comment.body.contains(marker))
        {
            return Ok(Some(issue.number.0));
        }
    }
    Ok(None)
}

fn check<C: Deref<Target: OwnerRepositoryClient + Sized>>(
    store: &FeedbackStore,
    root: &Path,
    id: &str,
    connect: &impl Fn(&ResolutionDeadline) -> Result<C, ApiError>,
) -> io::Result<BugReportReply> {
    let unreadable = |error: ApiError| {
        io::Error::other(format!(
            "gwt could not check whether the report arrived: {error}"
        ))
    };
    let deadline = upstream_deadline();
    match store.read_entry(id)? {
        StoredFeedback::Manual(_) => {
            let _sender = store.try_sender_lock(id).map_err(busy)?;
            let mut record = store.read(id)?;
            if record.state != FeedbackState::Uncertain {
                return Ok(finished(store, root, id));
            }
            let public = record.public_snapshot();
            let client = connect(&deadline).map_err(unreadable)?;
            let found = find_upstream(
                &*client,
                &public.marker(),
                |issue| {
                    same_kind(issue, public.input.kind)
                        && similarity(&issue.title, &public.input.title) >= 0.8
                },
                &deadline,
            )
            .map_err(unreadable)?;
            match found {
                Some(number) => {
                    record.state = FeedbackState::Sent;
                    record.issue_number = Some(number);
                    record.issue_url = Some(format!("{UPSTREAM_ISSUES}/{number}"));
                    record.error = None;
                }
                None => {
                    record.state = FeedbackState::Failed;
                    record.error = Some(
                        "gwt looked for this report on GitHub and did not find it, so it is safe to send it again.".into(),
                    );
                }
            }
            store.save(&record)?;
        }
        StoredFeedback::Auto(record) => {
            if record.state != FeedbackState::Uncertain {
                return Ok(finished(store, root, id));
            }
            let title = record.snapshot.report().title();
            let client = connect(&deadline).map_err(unreadable)?;
            let found = find_upstream(
                &*client,
                &record.snapshot.marker(),
                |issue| issue.title == title && issue.body.contains("\"safe_auto_v1\""),
                &deadline,
            )
            .map_err(unreadable)?;
            let Some(number) = found else {
                return Err(io::Error::other(
                    "gwt looked for this report on GitHub and did not find it. Automatic reports are not sent again from here.",
                ));
            };
            confirm_automatic(store, id, number)?;
        }
    }
    Ok(finished(store, root, id))
}

/// A report found upstream is a fact; the receipt only catches up with it.
fn confirm_automatic(store: &FeedbackStore, id: &str, number: u64) -> io::Result<()> {
    let record = store.read_auto(id)?;
    if let Some(attempt) = record
        .owned
        .as_ref()
        .and_then(|owned| owned.attempt.as_ref())
    {
        return store
            .finish_owned_attempt(id, attempt.id, Ok(number))
            .map(|_| ());
    }
    let _sender = store.try_sender_lock(id).map_err(busy)?;
    let mut record = store.read_auto(id)?;
    record.state = FeedbackState::Sent;
    record.issue_number = Some(number);
    record.error = None;
    store.save_auto(&record)
}

/// Whoever can write on an Issue can copy a marker, so only these count.
fn from_the_developers(comment: &RepositoryComment) -> bool {
    comment.author_login.as_deref().is_some_and(|author| {
        ["akiojin", "github-actions[bot]"]
            .iter()
            .any(|trusted| author.eq_ignore_ascii_case(trusted))
    })
}

/// What the developers recorded on the report: the Issue they work on, and the
/// newest release (`scripts/release_issue_refs.py` writes it when it is out).
fn recorded(comments: &[RepositoryComment], report: u64) -> (Option<u64>, Option<String>) {
    let mut owner = None;
    let mut released: Option<semver::Version> = None;
    for comment in comments
        .iter()
        .filter(|comment| from_the_developers(comment))
    {
        let line = comment.body.lines().next().unwrap_or("").trim_end();
        let fields = |kind: &str| {
            line.strip_prefix(&format!("<!-- gwt-feedback-{kind}:{report}:"))?
                .strip_suffix(" -->")
        };
        if let Some(number) = fields("owner").and_then(|number| number.parse().ok()) {
            owner = Some(number);
        } else if let Some((number, tag)) =
            fields("release").and_then(|fields| fields.split_once(':'))
        {
            owner = number.parse().ok().or(owner);
            let version = semver::Version::parse(tag.trim_start_matches('v')).ok();
            released = released.max(version);
        }
    }
    (owner, released.map(|version| version.to_string()))
}

/// Reads the report and the Issue it led to, once, because someone asked.
fn follow<C: Deref<Target: OwnerRepositoryClient + Sized>>(
    store: &FeedbackStore,
    root: &Path,
    id: &str,
    connect: &impl Fn(&ResolutionDeadline) -> Result<C, ApiError>,
) -> io::Result<BugReportReply> {
    let unreadable = |error: ApiError| {
        io::Error::other(format!(
            "gwt could not read what became of this report: {error}"
        ))
    };
    let (state, number) = match store.read_entry(id)? {
        StoredFeedback::Manual(record) => (record.state, record.issue_number),
        StoredFeedback::Auto(record) => (record.state, record.issue_number),
    };
    let Some(number) = number.filter(|_| state == FeedbackState::Sent) else {
        return Err(io::Error::other("This report has not reached GitHub."));
    };
    let deadline = upstream_deadline();
    let repository = RepositoryIdentity::gwt_upstream();
    let client = connect(&deadline).map_err(unreadable)?;
    let is_open = |number| {
        client
            .fetch_issue(&repository, IssueNumber(number), &deadline)
            .map(|issue| issue.state == IssueState::Open)
            .map_err(unreadable)
    };
    let open = is_open(number)?;
    let comments = client
        .list_comments(&repository, IssueNumber(number), &deadline)
        .map_err(unreadable)?;
    let (owner, version) = recorded(comments.items(), number);
    let stage = match (&version, owner) {
        (Some(_), _) => FeedbackStage::Released,
        // The report itself can be the task, when it was added to one.
        (None, Some(owner)) if owner != number && is_open(owner)? => FeedbackStage::Working,
        (None, Some(owner)) if owner != number => FeedbackStage::Finished,
        (None, _) if open => FeedbackStage::Open,
        (None, _) => FeedbackStage::Closed,
    };
    store.save_outcome(
        id,
        FeedbackOutcome {
            stage,
            owner: owner.filter(|owner| *owner != number),
            version,
            checked_at: UtcTimestamp::now(),
        },
    )?;
    Ok(finished(store, root, id))
}

/// Whether the gwt that runs now holds what went into `version`.
fn holds(running: &str, version: &str) -> bool {
    let parse = |version: &str| semver::Version::parse(version).ok();
    matches!((parse(running), parse(version)), (Some(running), Some(version)) if running >= version)
}

fn history(store: &FeedbackStore, root: &Path) -> Vec<BugReportSummary> {
    let asks_first = requires_approval(root);
    let mut outcomes = store.outcomes().unwrap_or_default();
    store
        .list(HISTORY_LIMIT)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| match entry {
            StoredFeedback::Manual(record) => {
                summarize(settle_interrupted(store, *record), asks_first)
            }
            StoredFeedback::Auto(record) => {
                let id = record.snapshot.id();
                summarize_automatic(reconcile_auto_status(store, &id).unwrap_or(record))
            }
        })
        .map(|mut summary| {
            summary.outcome = outcomes.remove(&summary.id).map(|found| ReportOutcome {
                installed: found
                    .version
                    .as_deref()
                    .is_some_and(|version| holds(env!("CARGO_PKG_VERSION"), version)),
                found,
            });
            summary
        })
        .collect()
}

/// `Sending` without a sender means gwt stopped in the middle: whether GitHub
/// took the report is unknown.
fn settle_interrupted(store: &FeedbackStore, record: FeedbackRecord) -> FeedbackRecord {
    if record.state != FeedbackState::Sending {
        return record;
    }
    let settle = || -> io::Result<FeedbackRecord> {
        let _sender = store.try_sender_lock(&record.id)?;
        let mut latest = store.read(&record.id)?;
        if latest.state == FeedbackState::Sending {
            latest.state = FeedbackState::Uncertain;
            latest.error = Some("gwt stopped while it was sending this report.".into());
            store.save(&latest)?;
        }
        Ok(latest)
    };
    settle().unwrap_or(record)
}

fn summarize(record: FeedbackRecord, asks_first: bool) -> BugReportSummary {
    BugReportSummary {
        author: match record.author {
            FeedbackAuthor::User => ReportAuthor::User,
            FeedbackAuthor::Agent if asks_first => ReportAuthor::Agent,
            FeedbackAuthor::Agent => ReportAuthor::Automatic,
        },
        state: match record.state {
            FeedbackState::Sent => ReportState::Sent,
            FeedbackState::Sending => ReportState::Sending,
            FeedbackState::Declined => ReportState::Kept,
            FeedbackState::PendingApproval => ReportState::Waiting,
            FeedbackState::Uncertain => ReportState::Uncertain,
            FeedbackState::Queued | FeedbackState::Failed | FeedbackState::Withheld => {
                ReportState::NotSent
            }
        },
        id: record.id,
        title: record.input.title,
        created_at: record.created_at,
        reason: record.error,
        issue_number: record.issue_number,
        issue_url: record.issue_url,
        outcome: None,
    }
}

fn summarize_automatic(record: AutoFeedbackRecord) -> BugReportSummary {
    BugReportSummary {
        id: record.snapshot.id(),
        title: record.snapshot.report().title(),
        created_at: record.created_at,
        author: ReportAuthor::Automatic,
        state: match record.state {
            FeedbackState::Sent => ReportState::Sent,
            FeedbackState::Queued | FeedbackState::Sending => ReportState::Sending,
            FeedbackState::Uncertain => ReportState::Uncertain,
            _ => ReportState::NotSent,
        },
        reason: record.error.map(|reason| automatic_reason(reason).into()),
        issue_number: record.issue_number,
        issue_url: record
            .issue_number
            .map(|number| format!("{UPSTREAM_ISSUES}/{number}")),
        outcome: None,
    }
}

fn automatic_reason(reason: AutoReason) -> &'static str {
    match reason {
        AutoReason::InsufficientInformation => {
            "gwt did not know which operation failed, so it had nothing safe to send."
        }
        AutoReason::PolicyUnavailable => "gwt could not read the Autonomous setting.",
        AutoReason::PolicyRevoked => "Work without asking was turned off before the report was sent.",
        AutoReason::WorkerUnavailable => "gwt could not start sending it.",
        AutoReason::AuthUnavailable => {
            "Automatic reports need a GitHub token in GH_TOKEN or GITHUB_TOKEN. Signing in to the GitHub CLI is not enough."
        }
        AutoReason::AuthRejected => "GitHub refused the token.",
        AutoReason::PreSubmitFailed => "GitHub could not be reached.",
        AutoReason::RemoteOutcomeUnknown | AutoReason::SenderInterrupted => {
            "The connection ended before GitHub answered."
        }
    }
}

#[cfg(test)]
mod tests;
