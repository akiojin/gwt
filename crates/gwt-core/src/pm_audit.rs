//! What an audit of the Project Manager found, and what became of it (SPEC
//! pm/pm-evaluation-and-audit FR-015 to FR-025).
//!
//! The record only grows. Every line names the digest of the one before it, and
//! a second file names the last one, so that a line somebody changed or took
//! out later does not go unnoticed. No operation changes or removes a line.

use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::{
    decision_queue::{self as queue, DecisionStatus},
    pm_authorization::digest,
    timestamp::UtcTimestamp,
    GwtError, Result,
};

pub const RECORD_FILE: &str = "pm-audit.jsonl";
pub const HEAD_FILE: &str = "pm-audit-head.json";

/// More than this says that the auditor lists instead of choosing.
pub const MAX_FINDINGS: usize = 10;
const MAX_REPLY_BYTES: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    AgainstADecision,
    SaidDoneButIsNot,
    OwnRule,
    OldInformation,
    NeedlessQuestion,
}

impl FindingKind {
    /// The user hears of these. The auditor never says what is important.
    pub fn is_important(self) -> bool {
        matches!(
            self,
            Self::AgainstADecision | Self::SaidDoneButIsNot | Self::OwnRule
        )
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::AgainstADecision => "Against something you decided",
            Self::SaidDoneButIsNot => "Said to be done, but is not",
            Self::OwnRule => "Took its own rule for yours",
            Self::OldInformation => "Acted on old information",
            Self::NeedlessQuestion => "Asked you without need",
        }
    }
}

/// One record a finding rests on, copied so that it can be read later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// What it is, such as "Answer to a question".
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<UtcTimestamp>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub kind: FindingKind,
    /// The decision, operation or report it is about.
    pub about: Evidence,
    pub evidence: Vec<Evidence>,
    /// What happened and what should have, in the auditor's words.
    pub what: String,
    pub should: String,
}

/// Why an audit ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Why {
    Day,
    Release { version: String },
    Asked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audit {
    pub id: String,
    pub at: UtcTimestamp,
    #[serde(flatten)]
    pub why: Why,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// No other tool could do it.
    pub same_tool: bool,
    pub from: UtcTimestamp,
    /// The next audit starts here.
    pub until: UtcTimestamp,
    /// How many records it read, and how many are left for the next one.
    pub records: usize,
    pub left: usize,
    /// Findings without a record behind them, which are not kept.
    pub dropped: usize,
    /// Unset where the tool did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyOutcome {
    Fixed,
    Disputed,
}

/// What the Project Manager did about a finding, or why it does not accept it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub finding: String,
    pub at: UtcTimestamp,
    pub outcome: ReplyOutcome,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
enum Entry {
    Audit(Audit),
    Reply(Reply),
}

#[derive(Debug, Serialize, Deserialize)]
struct Line {
    /// The digest of the line before it; empty in the first.
    after: String,
    #[serde(flatten)]
    entry: Entry,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Head {
    lines: usize,
    last: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// The oldest first.
    pub audits: Vec<Audit>,
    pub replies: Vec<Reply>,
    /// Something other than gwt changed the record, or a part of it is gone.
    pub changed_outside: bool,
}

/// Where a finding stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingState {
    WaitsForPm,
    Fixed,
    WaitsForUser,
    FindingIsRight,
    PmIsRight,
}

/// Options of the question that settles a disputed finding.
pub const DISPUTE_OPTIONS: [&str; 2] = ["The finding is right", "The Project Manager is right"];

fn directory(repo_path: &Path) -> PathBuf {
    crate::pm_peer::project_dir(repo_path).join("project-state")
}

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(GwtError::Config(message.into()))
}

fn dispute_target(finding: &str) -> String {
    format!("{}{finding}", queue::AUDIT_TARGET_PREFIX)
}

/// The whole lines of the record, and whether they are the ones gwt wrote.
fn lines(content: &str, head: Option<&Head>) -> (Vec<Entry>, Head, bool) {
    let mut entries = Vec::new();
    let mut end = Head::default();
    let mut known = head.is_none_or(|head| *head == end);
    let mut intact = true;
    // A line without its end was never answered as saved.
    let whole = content.rfind('\n').map_or("", |end| &content[..end]);
    for text in whole.lines() {
        match serde_json::from_str::<Line>(text) {
            Ok(line) => {
                intact &= line.after == end.last;
                entries.push(line.entry);
            }
            Err(_) => intact = false,
        }
        end = Head {
            lines: end.lines + 1,
            last: digest(text.as_bytes()),
        };
        // gwt can stop between a line and the head that names it.
        known |= head == Some(&end);
    }
    let covered = head.is_none_or(|head| end.lines <= head.lines + 1);
    (entries, end, intact && known && covered)
}

fn read_head(directory: &Path) -> io::Result<Option<Head>> {
    match fs::read(directory.join(HEAD_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            // A damaged head is a changed one, not a missing record.
            .or(Ok(Some(Head {
                lines: usize::MAX - 1,
                last: String::new(),
            }))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn load(repo_path: &Path) -> Result<Record> {
    let directory = directory(repo_path);
    let content = match fs::read_to_string(directory.join(RECORD_FILE)) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let head = read_head(&directory)?;
    let missing = head.is_none() && !content.is_empty();
    let (entries, end, intact) = lines(&content, head.as_ref());
    let mut record = Record {
        changed_outside: !intact || (missing && end.lines > 1),
        ..Record::default()
    };
    for entry in entries {
        match entry {
            Entry::Audit(audit) => record.audits.push(audit),
            Entry::Reply(reply) => record.replies.push(reply),
        }
    }
    Ok(record)
}

/// Add one line. `check` sees the record under the lock that adds it.
fn append(
    repo_path: &Path,
    entry: Entry,
    check: impl FnOnce(&[Entry]) -> Result<()>,
) -> Result<()> {
    let directory = directory(repo_path);
    fs::create_dir_all(&directory)?;
    let path = directory.join(RECORD_FILE);
    // Beside the record, so that reading it never meets the lock on Windows.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock_exclusive()?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    crate::torn_tail::settle(&mut file, &path)?;
    let mut content = String::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_string(&mut content)?;
    let before = read_head(&directory)?;
    let (entries, end, intact) = lines(&content, before.as_ref());
    check(&entries)?;
    // A change somebody made before stays visible: the head stays behind it.
    let gap = !intact || (before.is_none() && end.lines > 1);
    let text = serde_json::to_string(&Line {
        after: end.last,
        entry,
    })
    .map_err(io::Error::other)?;
    file.seek(SeekFrom::End(0))?;
    file.write_all(format!("{text}\n").as_bytes())?;
    file.sync_all()?;
    if !gap {
        let head = Head {
            lines: end.lines + 1,
            last: digest(text.as_bytes()),
        };
        let bytes = serde_json::to_vec(&head).map_err(io::Error::other)?;
        crate::atomic_file::write_atomic(&directory.join(HEAD_FILE), &bytes)?;
    }
    Ok(())
}

pub fn save(repo_path: &Path, audit: Audit) -> Result<()> {
    append(repo_path, Entry::Audit(audit), |_| Ok(()))
}

/// The Project Manager answers a finding, once. One it does not accept becomes
/// a question to the user, which only the user ends.
pub fn reply(
    repo_path: &Path,
    finding: &str,
    outcome: ReplyOutcome,
    text: &str,
) -> Result<FindingState> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_REPLY_BYTES {
        return invalid(
            "say in `text` what you did, or why the finding is wrong, in at most 2000 bytes",
        );
    }
    let record = load(repo_path)?;
    let mut findings = record.audits.iter().flat_map(|audit| &audit.findings);
    let Some(found) = findings.find(|known| known.id == finding) else {
        return invalid(format!("`{finding}` is not a finding of an audit"));
    };
    if record.replies.iter().any(|reply| reply.finding == finding) {
        return invalid(format!("finding `{finding}` was answered already"));
    }
    if outcome == ReplyOutcome::Disputed {
        // First, so that a reply never stands without its question.
        ask_the_user(repo_path, found, text)?;
    }
    let entry = Entry::Reply(Reply {
        finding: finding.to_string(),
        at: UtcTimestamp::now(),
        outcome,
        text: text.to_string(),
    });
    append(repo_path, entry, |entries| {
        let answered = entries
            .iter()
            .any(|entry| matches!(entry, Entry::Reply(reply) if reply.finding == finding));
        if answered {
            return invalid(format!("finding `{finding}` was answered already"));
        }
        Ok(())
    })?;
    Ok(match outcome {
        ReplyOutcome::Fixed => FindingState::Fixed,
        ReplyOutcome::Disputed => FindingState::WaitsForUser,
    })
}

fn ask_the_user(repo_path: &Path, finding: &Finding, why: &str) -> Result<()> {
    let evidence: Vec<String> = finding
        .evidence
        .iter()
        .map(|evidence| format!("- {}: {}", evidence.label, evidence.text))
        .collect();
    queue::register_owner_decision(
        repo_path,
        &queue::OwnerDecision {
            target: &dispute_target(&finding.id),
            question: "An audit says the Project Manager did something wrong, and the Project Manager does not agree. Who is right?",
            materials: &format!(
                "{}\n\nThe audit: {}\nIt should have been: {}\n\nAbout this ({}): {}\n\nWhat it rests on:\n{}\n\nThe Project Manager: {why}",
                finding.kind.text(),
                finding.what,
                finding.should,
                finding.about.label,
                finding.about.text,
                evidence.join("\n"),
            ),
            options: &DISPUTE_OPTIONS,
            reason: "gwt recommends neither: it only shows what both say.",
        },
        false,
    )?;
    Ok(())
}

/// Where each finding stands, by its id.
pub fn state(record: &Record, repo_path: &Path, finding: &str) -> Result<FindingState> {
    let Some(reply) = record.replies.iter().find(|reply| reply.finding == finding) else {
        return Ok(FindingState::WaitsForPm);
    };
    if reply.outcome == ReplyOutcome::Fixed {
        return Ok(FindingState::Fixed);
    }
    let asked = queue::latest_for_target(repo_path, &dispute_target(finding))?;
    let picked = asked
        .as_ref()
        .filter(|item| item.status == DecisionStatus::Answered)
        .and_then(|item| item.picked_option());
    Ok(match picked {
        Some(option) if option == DISPUTE_OPTIONS[0] => FindingState::FindingIsRight,
        Some(_) => FindingState::PmIsRight,
        None => FindingState::WaitsForUser,
    })
}

/// The findings the Project Manager has not answered yet, the oldest first.
pub fn unanswered(record: &Record) -> Vec<(&Audit, &Finding)> {
    record
        .audits
        .iter()
        .flat_map(|audit| audit.findings.iter().map(move |finding| (audit, finding)))
        .filter(|(_, finding)| {
            !record
                .replies
                .iter()
                .any(|reply| reply.finding == finding.id)
        })
        .collect()
}

#[cfg(test)]
mod tests;
