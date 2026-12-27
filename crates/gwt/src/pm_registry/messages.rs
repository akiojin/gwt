//! What became of each PM message (SPEC-3431 FR-081/082/086, Issue #9152).
//!
//! The delivery receipts prove only that a prompt reached its agent. This log
//! beside them adds what the PM asked for and what came back: the reply and its
//! deadline, a cancellation, and the one overdue notice. It never holds a gate:
//! a missing reply stops neither the agent, its PR nor its completion.
//!
//! A message for an Issue nobody works on is kept (Issue #9163): its text waits
//! in a file of its own until the agent of that Issue takes it, once.
//!
//! Every write runs under the delivery receipts' lock, so a cancellation and an
//! acknowledgement of the same message cannot both win.

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use time::Duration;

use super::{
    durable_atomic_write, load_pm_delivery_operation_receipts_unlocked,
    load_pm_delivery_receipts_unlocked, sync_parent_directory, validated_pm_delivery_operation,
    with_pm_prefs_lock, PmDeliveryReceipt, PmDeliveryReceiptStatus, PM_DELIVERY_LOOKUP_ANSWER,
};

/// The same grace an owner handoff gets to save its state.
pub const PM_MESSAGE_REPLY_TIMEOUT_SECS: u64 = 15 * 60;
pub const PM_MESSAGE_REPLY_TIMEOUT_RANGE: std::ops::RangeInclusive<u64> = 60..=86_400;
/// The most messages one `pm.message.read` page returns.
pub const PM_MESSAGE_MAX_PAGE: usize = 100;
/// What gwt answers a message for no pane, when its sender is the project's PM.
pub const PM_SENDER_IS_PM: &str = "sender_is_pm";
const EXCERPT_CHARS: usize = 200;
const REASON_CHARS: usize = 500;
/// The most one kept message may hold, and the most that is handed over at
/// once: agents cut off a longer hook context.
pub const PM_HELD_MESSAGE_CHARS: usize = 6_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmMessageOutcome {
    Accepted,
    Refused,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmMessageReply {
    pub outcome: PmMessageOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub recorded_at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmMessageCancellation {
    pub reason: String,
    pub recorded_at: UtcTimestamp,
}

/// What the PM asked for when it sent one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmMessageRequest {
    pub operation_id: String,
    pub target_window_id: String,
    pub text: String,
    /// `None` asks for no reply.
    pub reply_timeout_secs: Option<u64>,
    /// The undelivered message this one takes the place of.
    pub replaces: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MessageRow {
    operation_id: String,
    recorded_at: UtcTimestamp,
    #[serde(flatten)]
    event: MessageEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum MessageEvent {
    Sent {
        target_window_id: String,
        excerpt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_deadline: Option<UtcTimestamp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<String>,
    },
    /// The pane refused the message before any of it was written.
    NotSent {
        reason: String,
    },
    Replied {
        outcome: PmMessageOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Cancelled {
        reason: String,
    },
    OverdueNoticed,
    /// Kept for the next agent of an Issue nobody works on.
    Held {
        issue: u64,
        excerpt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_timeout_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<String>,
    },
    HandedOver {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_deadline: Option<UtcTimestamp>,
    },
    /// Its Issue ended before an agent took it.
    NotNeeded {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmMessageState {
    /// The agent has not acknowledged it yet.
    Undelivered,
    /// Delivered; no reply was asked for.
    Delivered,
    AwaitingReply,
    Accepted,
    Refused,
    Completed,
    Cancelled,
    NotSent,
    /// Kept until the agent of its Issue starts or goes on.
    Held,
    NotNeeded,
}

/// The agent that took a kept message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmMessageHandover {
    pub session_id: String,
    pub recorded_at: UtcTimestamp,
}

/// One message as `pm.message.read` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PmMessage {
    pub operation_id: String,
    pub state: PmMessageState,
    /// A requested reply is missing past its deadline.
    pub overdue: bool,
    pub target_window_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
    pub excerpt: String,
    pub sent_at: UtcTimestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_deadline: Option<UtcTimestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<PmMessageReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<PmMessageCancellation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_sent_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overdue_noticed_at: Option<UtcTimestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
    /// The Issue whose next agent gets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_for: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handed_over: Option<PmMessageHandover>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_needed_reason: Option<String>,
    #[serde(skip)]
    held_reply_timeout_secs: Option<u64>,
}

impl PmMessage {
    fn sent(operation_id: String, sent_at: UtcTimestamp) -> Self {
        Self {
            operation_id,
            state: PmMessageState::Undelivered,
            overdue: false,
            target_window_id: String::new(),
            target_session_id: None,
            excerpt: String::new(),
            sent_at,
            reply_deadline: None,
            reply: None,
            cancelled: None,
            not_sent_reason: None,
            overdue_noticed_at: None,
            replaces: None,
            replaced_by: None,
            held_for: None,
            handed_over: None,
            not_needed_reason: None,
            held_reply_timeout_secs: None,
        }
    }

    /// Kept, and still to be handed over.
    fn is_kept(&self) -> bool {
        self.held_for.is_some()
            && self.handed_over.is_none()
            && self.cancelled.is_none()
            && self.not_needed_reason.is_none()
            && self.not_sent_reason.is_none()
    }

    /// The session this message reached, by its receipt or by hand-over.
    fn addressee<'a>(&'a self, receipt: Option<&'a PmDeliveryReceipt>) -> Option<&'a str> {
        receipt
            .map(|receipt| receipt.target_session_id.as_str())
            .or_else(|| Some(self.handed_over.as_ref()?.session_id.as_str()))
    }

    fn reply_is_missing(&self) -> bool {
        self.reply_deadline.is_some()
            && self.reply.is_none()
            && self.cancelled.is_none()
            && self.not_sent_reason.is_none()
    }

    fn settle(&mut self, receipt: Option<&PmDeliveryReceipt>, now: UtcTimestamp) {
        self.target_session_id = self.addressee(receipt).map(str::to_string);
        self.state = if self.cancelled.is_some() {
            PmMessageState::Cancelled
        } else if let Some(reply) = &self.reply {
            match reply.outcome {
                PmMessageOutcome::Accepted => PmMessageState::Accepted,
                PmMessageOutcome::Refused => PmMessageState::Refused,
                PmMessageOutcome::Completed => PmMessageState::Completed,
            }
        } else if self.not_sent_reason.is_some() {
            PmMessageState::NotSent
        } else if self.not_needed_reason.is_some() {
            PmMessageState::NotNeeded
        } else if self.is_kept() {
            PmMessageState::Held
        } else if self.handed_over.is_none()
            && receipt.is_none_or(|it| it.status != PmDeliveryReceiptStatus::Verified)
        {
            PmMessageState::Undelivered
        } else if self.reply_deadline.is_some() {
            PmMessageState::AwaitingReply
        } else {
            PmMessageState::Delivered
        };
        self.overdue =
            self.reply_is_missing() && self.reply_deadline.is_some_and(|deadline| deadline < now);
    }
}

fn messages_path(receipt_path: &Path) -> PathBuf {
    receipt_path.with_file_name("pm-messages.jsonl")
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn one_line(text: &str, chars: usize) -> String {
    let text = gwt_core::error_ledger::redact_credentials(text);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(chars) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

fn load(receipt_path: &Path) -> io::Result<Vec<PmMessage>> {
    Ok(load_log(receipt_path)?.0)
}

/// Fold the log, oldest message first, with the line numbers of the rows that
/// are no message this gwt can read. An earlier gwt kept rows of another shape
/// in a file of this name, so one such row must not stop the rest; it stays in
/// the log untouched. A last row without its newline was cut off by a crash and
/// is skipped here; the next append removes it.
fn load_log(receipt_path: &Path) -> io::Result<(Vec<PmMessage>, Vec<usize>)> {
    let raw = match fs::read(messages_path(receipt_path)) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error),
    };
    let complete = raw
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(&raw[..0], |end| &raw[..end]);
    let mut messages: Vec<PmMessage> = Vec::new();
    let mut unreadable = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (line, bytes) in complete.split(|byte| *byte == b'\n').enumerate() {
        if bytes.trim_ascii().is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_slice::<MessageRow>(bytes) else {
            unreadable.push(line + 1);
            continue;
        };
        let at = match (index.get(&row.operation_id), &row.event) {
            (Some(at), _) => *at,
            (None, MessageEvent::Sent { .. } | MessageEvent::Held { .. }) => {
                index.insert(row.operation_id.clone(), messages.len());
                messages.push(PmMessage::sent(row.operation_id.clone(), row.recorded_at));
                messages.len() - 1
            }
            // The row that sent this message is lost.
            (None, _) => {
                unreadable.push(line + 1);
                continue;
            }
        };
        if let MessageEvent::Sent {
            replaces: Some(replaced),
            ..
        }
        | MessageEvent::Held {
            replaces: Some(replaced),
            ..
        } = &row.event
        {
            if let Some(replaced) = index.get(replaced) {
                messages[*replaced].replaced_by = Some(row.operation_id.clone());
            }
        }
        let message = &mut messages[at];
        match row.event {
            MessageEvent::Sent {
                target_window_id,
                excerpt,
                reply_deadline,
                replaces,
            } => {
                message.target_window_id = target_window_id;
                message.excerpt = excerpt;
                message.reply_deadline = reply_deadline;
                message.replaces = replaces;
                message.not_sent_reason = None;
            }
            MessageEvent::NotSent { reason } => message.not_sent_reason = Some(reason),
            MessageEvent::Replied { outcome, reason } => {
                message.reply = Some(PmMessageReply {
                    outcome,
                    reason,
                    recorded_at: row.recorded_at,
                });
            }
            MessageEvent::Cancelled { reason } => {
                message.cancelled = Some(PmMessageCancellation {
                    reason,
                    recorded_at: row.recorded_at,
                });
            }
            MessageEvent::OverdueNoticed => message.overdue_noticed_at = Some(row.recorded_at),
            MessageEvent::Held {
                issue,
                excerpt,
                reply_timeout_secs,
                replaces,
            } => {
                message.held_for = Some(issue);
                message.excerpt = excerpt;
                message.held_reply_timeout_secs = reply_timeout_secs;
                message.replaces = replaces;
            }
            MessageEvent::HandedOver {
                session_id,
                reply_deadline,
            } => {
                message.reply_deadline = reply_deadline;
                message.handed_over = Some(PmMessageHandover {
                    session_id,
                    recorded_at: row.recorded_at,
                });
            }
            MessageEvent::NotNeeded { reason } => message.not_needed_reason = Some(reason),
        }
    }
    Ok((messages, unreadable))
}

/// Append rows durably. The caller holds the delivery lock.
fn append(
    receipt_path: &Path,
    now: UtcTimestamp,
    rows: Vec<(String, MessageEvent)>,
) -> io::Result<()> {
    let path = messages_path(receipt_path);
    let mut lines = Vec::new();
    for (operation_id, event) in rows {
        let row = MessageRow {
            operation_id,
            recorded_at: now,
            event,
        };
        serde_json::to_writer(&mut lines, &row).map_err(io::Error::other)?;
        lines.push(b'\n');
    }
    let existing = match fs::read(&path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    let complete = existing
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    if complete < existing.len() {
        fs::OpenOptions::new()
            .write(true)
            .open(&path)?
            .set_len(complete as u64)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    file.write_all(&lines)?;
    file.sync_all()?;
    sync_parent_directory(&path)
}

fn find(receipt_path: &Path, operation_id: &str) -> io::Result<PmMessage> {
    load(receipt_path)?
        .into_iter()
        .find(|message| message.operation_id == operation_id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no PM message has operation {operation_id}; inspect pm.message.read"),
            )
        })
}

fn receipt(receipt_path: &Path, operation_id: &str) -> io::Result<Option<PmDeliveryReceipt>> {
    let receipts = load_pm_delivery_operation_receipts_unlocked(
        &PM_DELIVERY_LOOKUP_ANSWER,
        receipt_path,
        operation_id,
    )?;
    Ok(validated_pm_delivery_operation(&receipts, operation_id)?
        .last()
        .copied()
        .cloned())
}

/// Record a message before it is written to the pane, after withdrawing the
/// one it replaces. A replay of the same operation adds nothing.
pub fn record_pm_message(
    receipt_path: &Path,
    request: &PmMessageRequest,
    now: UtcTimestamp,
) -> io::Result<()> {
    with_pm_prefs_lock(receipt_path, || {
        let messages = load(receipt_path)?;
        if let Some(existing) = messages
            .iter()
            .find(|message| message.operation_id == request.operation_id)
        {
            if existing.cancelled.is_some() {
                return Err(invalid("this PM message was cancelled; send a new one"));
            }
            if let Some(issue) = existing.held_for {
                return Err(invalid(format!(
                    "this PM message is the one kept for Issue #{issue}; send a new one"
                )));
            }
            if existing.not_sent_reason.is_none() {
                return Ok(());
            }
        }
        if let Some(replaced) = &request.replaces {
            cancel(
                receipt_path,
                replaced,
                &format!("replaced by {}", request.operation_id),
                now,
            )?;
        }
        append(
            receipt_path,
            now,
            vec![(
                request.operation_id.clone(),
                MessageEvent::Sent {
                    target_window_id: request.target_window_id.clone(),
                    excerpt: one_line(&request.text, EXCERPT_CHARS),
                    reply_deadline: request
                        .reply_timeout_secs
                        .map(|seconds| now + Duration::seconds(seconds as i64)),
                    replaces: request.replaces.clone(),
                },
            )],
        )
    })
}

/// A failed send that never reached the pane leaves nobody to reply. A send
/// whose fate is unknown keeps waiting.
pub fn record_pm_message_failure(
    receipt_path: &Path,
    operation_id: &str,
    reason: &str,
    now: UtcTimestamp,
) -> io::Result<()> {
    with_pm_prefs_lock(receipt_path, || {
        let message = find(receipt_path, operation_id)?;
        if message.not_sent_reason.is_some()
            || receipt(receipt_path, operation_id)?
                .is_some_and(|receipt| receipt.status != PmDeliveryReceiptStatus::Refused)
        {
            return Ok(());
        }
        append(
            receipt_path,
            now,
            vec![(
                operation_id.to_string(),
                MessageEvent::NotSent {
                    reason: one_line(reason, REASON_CHARS),
                },
            )],
        )
    })
}

/// Record the addressed agent's answer. The same answer twice is one record;
/// `accepted` may still become `refused` or `completed`, which are final.
pub fn reply_to_pm_message(
    receipt_path: &Path,
    session_id: &str,
    operation_id: &str,
    outcome: PmMessageOutcome,
    reason: Option<&str>,
    now: UtcTimestamp,
) -> io::Result<PmMessage> {
    let reason = reason
        .map(|reason| one_line(reason, REASON_CHARS))
        .filter(|reason| !reason.is_empty());
    if outcome == PmMessageOutcome::Refused && reason.is_none() {
        return Err(invalid("a refused PM message needs a reason"));
    }
    with_pm_prefs_lock(receipt_path, || {
        let mut message = find(receipt_path, operation_id)?;
        let receipt = receipt(receipt_path, operation_id)?;
        if message
            .addressee(receipt.as_ref())
            .is_none_or(|addressee| addressee != session_id)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "only the agent this PM message was sent to can reply to it",
            ));
        }
        if message.cancelled.is_some() {
            return Err(invalid("this PM message was cancelled"));
        }
        match &message.reply {
            Some(reply) if reply.outcome == outcome => {}
            Some(reply) if reply.outcome != PmMessageOutcome::Accepted => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "this PM message already has a final reply",
                ));
            }
            Some(_) if outcome == PmMessageOutcome::Accepted => unreachable!("same outcome"),
            _ => {
                append(
                    receipt_path,
                    now,
                    vec![(
                        operation_id.to_string(),
                        MessageEvent::Replied {
                            outcome,
                            reason: reason.clone(),
                        },
                    )],
                )?;
                message.reply = Some(PmMessageReply {
                    outcome,
                    reason,
                    recorded_at: now,
                });
            }
        }
        message.settle(receipt.as_ref(), now);
        Ok(message)
    })
}

/// Withdraw a message its agent has not taken up. The prompt may already sit in
/// the agent's input; its own prompt hook then drops it
/// ([`cancelled_pm_message`]).
pub fn cancel_pm_message(
    receipt_path: &Path,
    operation_id: &str,
    reason: &str,
    now: UtcTimestamp,
) -> io::Result<PmMessage> {
    with_pm_prefs_lock(receipt_path, || {
        cancel(receipt_path, operation_id, reason, now)
    })
}

fn cancel(
    receipt_path: &Path,
    operation_id: &str,
    reason: &str,
    now: UtcTimestamp,
) -> io::Result<PmMessage> {
    let reason = one_line(reason, REASON_CHARS);
    if reason.is_empty() {
        return Err(invalid("cancelling a PM message needs a reason"));
    }
    let mut message = find(receipt_path, operation_id)?;
    let receipt = receipt(receipt_path, operation_id)?;
    if let Some(not_needed) = &message.not_needed_reason {
        return Err(invalid(format!(
            "PM message {operation_id} was not handed over: {not_needed}"
        )));
    }
    if message.cancelled.is_none() {
        // Grok records the prompt when its turn begins, before it proves the
        // turn was accepted, so that message is already on its way in.
        if message.reply.is_some()
            || message.handed_over.is_some()
            || receipt.as_ref().is_some_and(|receipt| {
                receipt.status == PmDeliveryReceiptStatus::Verified || receipt.grok_prompt.is_some()
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("PM message {operation_id} was already delivered; send a new message to change course"),
            ));
        }
        append(
            receipt_path,
            now,
            vec![(
                operation_id.to_string(),
                MessageEvent::Cancelled {
                    reason: reason.clone(),
                },
            )],
        )?;
        message.cancelled = Some(PmMessageCancellation {
            reason,
            recorded_at: now,
        });
    }
    // Also when it was cancelled before: the text may have outlived that.
    if let Some(issue) = message.held_for {
        remove_text(receipt_path, issue, operation_id)?;
    }
    message.settle(receipt.as_ref(), now);
    Ok(message)
}

/// A kept message as it is handed over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldPmMessage {
    pub operation_id: String,
    pub sent_at: UtcTimestamp,
    /// What the PM wrote, whole.
    pub text: String,
    pub reply_timeout_secs: Option<u64>,
}

fn texts_dir(receipt_path: &Path) -> PathBuf {
    receipt_path.with_file_name("pm-held-messages")
}

fn text_path(receipt_path: &Path, issue: u64, operation_id: &str) -> PathBuf {
    texts_dir(receipt_path).join(format!("{issue}-{operation_id}.txt"))
}

fn remove_text(receipt_path: &Path, issue: u64, operation_id: &str) -> io::Result<()> {
    match fs::remove_file(text_path(receipt_path, issue, operation_id)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The Issues that texts are kept for. Reads names only, so a hook can ask on
/// every event.
pub fn issues_with_held_pm_messages(receipt_path: &Path) -> io::Result<Vec<u64>> {
    let entries = match fs::read_dir(texts_dir(receipt_path)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut issues = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        if let Some(issue) = name
            .to_str()
            .filter(|name| name.ends_with(".txt"))
            .and_then(|name| name.split_once('-')?.0.parse().ok())
        {
            issues.push(issue);
        }
    }
    issues.sort_unstable();
    issues.dedup();
    Ok(issues)
}

/// Keep a message for the next agent of `issue`. Asking again for the same
/// operation changes nothing.
pub fn hold_pm_message(
    receipt_path: &Path,
    issue: u64,
    request: &PmMessageRequest,
    now: UtcTimestamp,
) -> io::Result<PmMessage> {
    if uuid::Uuid::parse_str(&request.operation_id).map_or(true, |id| {
        id.hyphenated().to_string() != request.operation_id
    }) {
        return Err(invalid("a PM message needs a canonical operation id"));
    }
    if request.text.trim().is_empty() {
        return Err(invalid("a PM message needs a text"));
    }
    if request.text.chars().count() > PM_HELD_MESSAGE_CHARS {
        return Err(invalid(format!(
            "a kept PM message holds at most {PM_HELD_MESSAGE_CHARS} characters; write the rest in the Issue"
        )));
    }
    with_pm_prefs_lock(receipt_path, || {
        let existing = load(receipt_path)?
            .into_iter()
            .find(|message| message.operation_id == request.operation_id);
        if let Some(mut existing) = existing {
            if existing.held_for != Some(issue) {
                return Err(invalid(
                    "this operation id belongs to another PM message; omit it to send a new one",
                ));
            }
            existing.settle(None, now);
            return Ok(existing);
        }
        if let Some(replaced) = &request.replaces {
            cancel(
                receipt_path,
                replaced,
                &format!("replaced by {}", request.operation_id),
                now,
            )?;
        }
        // The text first, and on the disk: a row never names a text that a
        // crash took.
        let texts = texts_dir(receipt_path);
        fs::create_dir_all(&texts)?;
        sync_parent_directory(&texts)?;
        durable_atomic_write(
            &text_path(receipt_path, issue, &request.operation_id),
            request.text.as_bytes(),
        )?;
        let kept = append(
            receipt_path,
            now,
            vec![(
                request.operation_id.clone(),
                MessageEvent::Held {
                    issue,
                    excerpt: one_line(&request.text, EXCERPT_CHARS),
                    reply_timeout_secs: request.reply_timeout_secs,
                    replaces: request.replaces.clone(),
                },
            )],
        );
        let mut message = match (find(receipt_path, &request.operation_id), kept) {
            // An error after the row was written: it is kept all the same.
            (Ok(message), _) => message,
            (Err(error), Err(cause)) => {
                // No row names the text, so nothing would ever remove it.
                if error.kind() == io::ErrorKind::NotFound {
                    remove_text(receipt_path, issue, &request.operation_id)?;
                }
                return Err(cause);
            }
            (Err(error), Ok(())) => return Err(error),
        };
        message.settle(None, now);
        Ok(message)
    })
}

/// Hand the messages kept for `issue` to the agent of `session_id`, oldest
/// first. What is returned is recorded as handed over before anybody sees it,
/// so neither another session nor a restarted gwt gives it a second time. What
/// does not fit into one hand-over stays for the next. `may_take` is asked last,
/// right before they are recorded: the session may have lost the Issue since.
pub fn take_held_pm_messages(
    receipt_path: &Path,
    issue: u64,
    session_id: &str,
    may_take: impl FnOnce() -> bool,
    now: UtcTimestamp,
) -> io::Result<Vec<HeldPmMessage>> {
    if !issues_with_held_pm_messages(receipt_path)?.contains(&issue) {
        return Ok(Vec::new());
    }
    let mut handed_over = Vec::new();
    let result = with_pm_prefs_lock(receipt_path, || {
        let mut taken: Vec<HeldPmMessage> = Vec::new();
        let mut rows = Vec::new();
        let mut chars = 0;
        for message in load(receipt_path)? {
            if message.held_for != Some(issue) || !message.is_kept() {
                continue;
            }
            let operation_id = message.operation_id;
            let text = match fs::read_to_string(text_path(receipt_path, issue, &operation_id)) {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    rows.push((
                        operation_id,
                        MessageEvent::NotSent {
                            reason: "its text is gone".into(),
                        },
                    ));
                    continue;
                }
                Err(error) => return Err(error),
            };
            chars += text.chars().count();
            if !taken.is_empty() && chars > PM_HELD_MESSAGE_CHARS {
                break;
            }
            let reply_timeout_secs = message.held_reply_timeout_secs;
            rows.push((
                operation_id.clone(),
                MessageEvent::HandedOver {
                    session_id: session_id.to_string(),
                    reply_deadline: reply_timeout_secs
                        .map(|seconds| now + Duration::seconds(seconds as i64)),
                },
            ));
            taken.push(HeldPmMessage {
                operation_id,
                sent_at: message.sent_at,
                text,
                reply_timeout_secs,
            });
        }
        if !taken.is_empty() && !may_take() {
            return Ok(());
        }
        let mut on_disk = true;
        if !rows.is_empty() {
            if let Err(error) = append(receipt_path, now, rows) {
                // Rows that made it into the log are spent: nobody else gets
                // these messages, so this session does.
                let messages = load(receipt_path)?;
                taken.retain(|taken| {
                    messages.iter().any(|message| {
                        message.operation_id == taken.operation_id && message.handed_over.is_some()
                    })
                });
                if taken.is_empty() {
                    return Err(error);
                }
                tracing::warn!(%error, issue, "PM messages were handed over with a late error");
                // A crash may still take those rows. The texts stay until the
                // rows are on the disk, so it cannot take both.
                on_disk = sync_log(receipt_path).is_ok();
            }
        }
        handed_over = taken;
        // They are recorded as handed over, so a text that stays behind must
        // not keep them from the agent. The next hand-over removes it.
        if on_disk {
            if let Err(error) = remove_settled_texts(receipt_path) {
                tracing::warn!(%error, issue, "texts of settled PM messages were not removed");
            }
        }
        Ok(())
    });
    match result {
        Ok(()) => Ok(handed_over),
        // The lock was not given back cleanly, but these are spent already.
        Err(error) if !handed_over.is_empty() => {
            tracing::warn!(%error, issue, "PM messages were handed over with a late error");
            Ok(handed_over)
        }
        Err(error) => Err(error),
    }
}

fn sync_log(receipt_path: &Path) -> io::Result<()> {
    let path = messages_path(receipt_path);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .sync_all()?;
    sync_parent_directory(&path)
}

/// Give up what is kept for Issues that ended.
pub fn drop_held_pm_messages(
    receipt_path: &Path,
    ended: impl Fn(u64) -> bool,
    now: UtcTimestamp,
) -> io::Result<()> {
    let mut issues = issues_with_held_pm_messages(receipt_path)?;
    issues.retain(|issue| ended(*issue));
    if issues.is_empty() {
        return Ok(());
    }
    with_pm_prefs_lock(receipt_path, || {
        let rows: Vec<_> = load(receipt_path)?
            .into_iter()
            .filter(|message| message.is_kept())
            .filter_map(|message| {
                let issue = message.held_for.filter(|issue| issues.contains(issue))?;
                Some((
                    message.operation_id,
                    MessageEvent::NotNeeded {
                        reason: format!("Issue #{issue} was closed"),
                    },
                ))
            })
            .collect();
        if !rows.is_empty() {
            append(receipt_path, now, rows)?;
        }
        remove_settled_texts(receipt_path)
    })
}

/// Remove the texts of kept messages whose fate is recorded.
fn remove_settled_texts(receipt_path: &Path) -> io::Result<()> {
    for message in load(receipt_path)? {
        if let Some(issue) = message.held_for.filter(|_| !message.is_kept()) {
            remove_text(receipt_path, issue, &message.operation_id)?;
        }
    }
    Ok(())
}

/// The cancellation of one message, for the paths that must not deliver it.
/// Takes no lock: the acknowledgement checks again under the lock.
pub fn cancelled_pm_message(
    receipt_path: &Path,
    operation_id: &str,
) -> io::Result<Option<PmMessageCancellation>> {
    Ok(load(receipt_path)?
        .into_iter()
        .find(|message| message.operation_id == operation_id)
        .and_then(|message| message.cancelled))
}

/// Which messages `pm.message.read` lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmMessageFilter {
    #[default]
    All,
    Undelivered,
    AwaitingReply,
    Overdue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PmMessagePage {
    /// How many messages match the filter, including those not listed.
    pub total: usize,
    pub messages: Vec<PmMessage>,
    /// Line numbers of the rows that are not messages this gwt can read. They
    /// stay in the log as they are.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreadable_rows: Vec<usize>,
}

/// The matching messages, newest first.
pub fn list_pm_messages(
    receipt_path: &Path,
    filter: PmMessageFilter,
    limit: usize,
    now: UtcTimestamp,
) -> io::Result<PmMessagePage> {
    let ((mut messages, unreadable_rows), receipts) = with_pm_prefs_lock(receipt_path, || {
        Ok((
            load_log(receipt_path)?,
            load_pm_delivery_receipts_unlocked(receipt_path)?,
        ))
    })?;
    let latest: HashMap<&str, &PmDeliveryReceipt> = receipts
        .iter()
        .map(|receipt| (receipt.operation_id.as_str(), receipt))
        .collect();
    for message in &mut messages {
        message.settle(latest.get(message.operation_id.as_str()).copied(), now);
    }
    messages.retain(|message| match filter {
        PmMessageFilter::All => true,
        PmMessageFilter::Undelivered => matches!(
            message.state,
            PmMessageState::Undelivered | PmMessageState::Held
        ),
        PmMessageFilter::AwaitingReply => message.state == PmMessageState::AwaitingReply,
        PmMessageFilter::Overdue => message.overdue,
    });
    let total = messages.len();
    messages.reverse();
    messages.truncate(limit.min(PM_MESSAGE_MAX_PAGE));
    Ok(PmMessagePage {
        total,
        messages,
        unreadable_rows,
    })
}

/// One message by its operation id.
pub fn read_pm_message(
    receipt_path: &Path,
    operation_id: &str,
    now: UtcTimestamp,
) -> io::Result<PmMessage> {
    with_pm_prefs_lock(receipt_path, || {
        let mut message = find(receipt_path, operation_id)?;
        message.settle(receipt(receipt_path, operation_id)?.as_ref(), now);
        Ok(message)
    })
}

/// Messages whose deadline passed since the PM was last told. Each one is
/// returned once, ever: the notice is durable before it is shown, so another
/// PM or a restarted gwt does not repeat it.
pub fn take_overdue_pm_messages(
    receipt_path: &Path,
    now: UtcTimestamp,
) -> io::Result<Vec<PmMessage>> {
    let overdue = |message: &PmMessage| {
        message.overdue_noticed_at.is_none()
            && message.reply_is_missing()
            && message.reply_deadline.is_some_and(|it| it < now)
    };
    // Most turns have nothing overdue; they read one file and take no lock.
    if !load(receipt_path)?.iter().any(overdue) {
        return Ok(Vec::new());
    }
    with_pm_prefs_lock(receipt_path, || {
        let mut messages = load(receipt_path)?;
        messages.retain(overdue);
        for message in &mut messages {
            message.settle(receipt(receipt_path, &message.operation_id)?.as_ref(), now);
        }
        append(
            receipt_path,
            now,
            messages
                .iter()
                .map(|message| (message.operation_id.clone(), MessageEvent::OverdueNoticed))
                .collect(),
        )?;
        Ok(messages)
    })
}

/// What the delivered prompt adds so that its agent can answer. The wording
/// depends only on the request, so a replay delivers the same body.
pub fn pm_message_reply_instruction(operation_id: &str, timeout_secs: u64) -> String {
    format!(
        " (The PM asks for a reply within {} minutes: run gwtd operation `pm.message.reply` with \
         params {{\"operation_id\":\"{operation_id}\",\"outcome\":\"accepted\"}}. outcome is \
         accepted, refused or completed; refused needs a reason. Keep working meanwhile: a \
         missing reply blocks nothing.)",
        timeout_secs.div_ceil(60)
    )
}

#[cfg(test)]
mod tests {
    use super::super::{
        finish_pm_delivery_receipt, prepare_pm_delivery_receipt, PmDeliveryReceipt,
    };
    use super::*;

    const FIRST: &str = "11111111-1111-4111-8111-111111111111";
    const SECOND: &str = "22222222-2222-4222-8222-222222222222";

    fn at(seconds: i64) -> UtcTimestamp {
        UtcTimestamp::parse_rfc3339("2026-12-25T00:00:00Z").unwrap() + Duration::seconds(seconds)
    }

    fn send(path: &Path, id: &str, reply_timeout_secs: Option<u64>, replaces: Option<&str>) {
        record_pm_message(
            path,
            &PmMessageRequest {
                operation_id: id.into(),
                target_window_id: "tab::agent".into(),
                text: "Rebase\nonto the base branch".into(),
                reply_timeout_secs,
                replaces: replaces.map(str::to_string),
            },
            at(0),
        )
        .unwrap();
        prepare_pm_delivery_receipt(
            path,
            &PmDeliveryReceipt {
                operation_id: id.into(),
                recorded_at: at(0).to_rfc3339_seconds(),
                status: PmDeliveryReceiptStatus::Prepared,
                principal_session_id: "pm".into(),
                target_window_id: "tab::agent".into(),
                target_session_id: "agent".into(),
                body_sha256: "a".repeat(64),
                grok_prompt: None,
                reason: None,
            },
        )
        .unwrap();
    }

    fn acknowledge(path: &Path, id: &str) -> io::Result<PmDeliveryReceiptStatus> {
        finish_pm_delivery_receipt(
            path,
            id,
            "agent",
            &"a".repeat(64),
            PmDeliveryReceiptStatus::Verified,
            None,
        )
    }

    fn rows(path: &Path) -> usize {
        fs::read_to_string(messages_path(path))
            .unwrap()
            .lines()
            .count()
    }

    #[test]
    fn only_the_addressed_agent_replies_and_one_answer_is_one_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        send(&path, FIRST, Some(900), None);
        acknowledge(&path, FIRST).unwrap();
        let reply = |session: &str, outcome, reason: Option<&str>| {
            reply_to_pm_message(&path, session, FIRST, outcome, reason, at(60))
        };
        for stranger in ["pm", "other-agent", ""] {
            assert_eq!(
                reply(stranger, PmMessageOutcome::Accepted, None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        assert!(reply("agent", PmMessageOutcome::Refused, Some("  ")).is_err());
        assert_eq!(rows(&path), 1);

        let accepted = reply("agent", PmMessageOutcome::Accepted, None).unwrap();
        assert_eq!(accepted.state, PmMessageState::Accepted);
        assert_eq!(
            reply("agent", PmMessageOutcome::Accepted, None).unwrap(),
            accepted
        );
        assert_eq!(rows(&path), 2);
        assert_eq!(
            reply("agent", PmMessageOutcome::Completed, Some("done"))
                .unwrap()
                .state,
            PmMessageState::Completed
        );
        reply("agent", PmMessageOutcome::Completed, Some("done")).unwrap();
        assert_eq!(rows(&path), 3);
        assert_eq!(
            reply("agent", PmMessageOutcome::Refused, Some("changed my mind"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn a_cancelled_message_is_never_acknowledged_and_a_delivered_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        send(&path, FIRST, Some(900), None);
        assert!(cancelled_pm_message(&path, FIRST).unwrap().is_none());
        let cancelled = cancel_pm_message(&path, FIRST, "scope changed", at(5)).unwrap();
        assert_eq!(cancelled.state, PmMessageState::Cancelled);
        assert_eq!(
            cancel_pm_message(&path, FIRST, "again", at(6))
                .unwrap()
                .cancelled,
            cancelled.cancelled
        );
        assert!(cancelled_pm_message(&path, FIRST).unwrap().is_some());
        assert!(acknowledge(&path, FIRST).is_err());
        assert!(take_overdue_pm_messages(&path, at(9_000))
            .unwrap()
            .is_empty());

        // A new message withdraws the undelivered one it replaces.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        send(&path, FIRST, None, None);
        send(&path, SECOND, None, Some(FIRST));
        let page = list_pm_messages(&path, PmMessageFilter::All, 10, at(1)).unwrap();
        assert_eq!(page.messages[1].state, PmMessageState::Cancelled);
        assert_eq!(page.messages[1].replaced_by.as_deref(), Some(SECOND));
        acknowledge(&path, SECOND).unwrap();
        let error = cancel_pm_message(&path, SECOND, "too late", at(9)).unwrap_err();
        assert!(error.to_string().contains("already delivered"), "{error}");
        let third = PmMessageRequest {
            operation_id: "33333333-3333-4333-8333-333333333333".into(),
            target_window_id: "tab::agent".into(),
            text: "instead".into(),
            reply_timeout_secs: None,
            replaces: Some(SECOND.into()),
        };
        assert!(record_pm_message(&path, &third, at(9)).is_err());
        assert_eq!(
            list_pm_messages(&path, PmMessageFilter::All, 10, at(9))
                .unwrap()
                .total,
            2
        );
    }

    #[test]
    fn each_overdue_message_is_announced_once_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        assert!(take_overdue_pm_messages(&path, at(0)).unwrap().is_empty());
        send(&path, FIRST, Some(900), None);
        send(&path, SECOND, None, None);
        acknowledge(&path, FIRST).unwrap();
        assert!(take_overdue_pm_messages(&path, at(900)).unwrap().is_empty());
        // Nothing is held in memory: every call reads the durable log again.
        let noticed = take_overdue_pm_messages(&path, at(901)).unwrap();
        assert_eq!(noticed.len(), 1);
        assert_eq!(noticed[0].operation_id, FIRST);
        assert_eq!(noticed[0].excerpt, "Rebase onto the base branch");
        assert!(noticed[0].overdue);
        assert!(take_overdue_pm_messages(&path, at(902)).unwrap().is_empty());
        let overdue = list_pm_messages(&path, PmMessageFilter::Overdue, 10, at(902)).unwrap();
        assert_eq!(overdue.total, 1);
        assert_eq!(overdue.messages[0].state, PmMessageState::AwaitingReply);
        // A late reply still counts and ends it.
        reply_to_pm_message(
            &path,
            "agent",
            FIRST,
            PmMessageOutcome::Accepted,
            None,
            at(1_000),
        )
        .unwrap();
        assert!(!read_pm_message(&path, FIRST, at(2_000)).unwrap().overdue);
    }

    #[test]
    fn older_receipts_a_refused_send_and_a_cut_off_row_stay_readable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        // Receipts from before this log have no message row.
        fs::write(
            &path,
            format!(
                "{{\"operation_id\":\"{FIRST}\",\"recorded_at\":\"2026-12-01T00:00:00Z\",\"status\":\"prepared\",\"principal_session_id\":\"pm\",\"target_window_id\":\"w\",\"target_session_id\":\"agent\",\"body_sha256\":\"{}\"}}\n",
                "a".repeat(64)
            ),
        )
        .unwrap();
        assert_eq!(
            list_pm_messages(&path, PmMessageFilter::All, 10, at(0))
                .unwrap()
                .total,
            0
        );
        acknowledge(&path, FIRST).unwrap();

        let request = PmMessageRequest {
            operation_id: SECOND.into(),
            target_window_id: "tab::agent".into(),
            text: "hello".into(),
            reply_timeout_secs: Some(60),
            replaces: None,
        };
        record_pm_message(&path, &request, at(0)).unwrap();
        record_pm_message_failure(&path, SECOND, "target is not live", at(1)).unwrap();
        assert_eq!(
            read_pm_message(&path, SECOND, at(500)).unwrap().state,
            PmMessageState::NotSent
        );
        assert!(take_overdue_pm_messages(&path, at(500)).unwrap().is_empty());
        let mut log = fs::read_to_string(messages_path(&path)).unwrap();
        log.push_str("{\"operation_id\":\"cut");
        fs::write(messages_path(&path), log).unwrap();
        // The same operation may be tried again once the target is back.
        record_pm_message(&path, &request, at(600)).unwrap();
        assert_eq!(rows(&path), 3);
        assert_eq!(
            read_pm_message(&path, SECOND, at(601)).unwrap().state,
            PmMessageState::Undelivered
        );
    }

    /// Issue #3431 T-MSGLOG-1 / AC-137.
    #[test]
    fn rows_it_cannot_read_stop_no_message_and_stay_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        // The first two rows have the shape an earlier gwt wrote to this file.
        let mut unreadable = Vec::new();
        unreadable.extend_from_slice(b"{\"delivered\":true,\"error\":null,\"pm_session_id\":\"pm\",\"ts\":\"2026-08-11T00:00:00Z\",\"window_id\":\"tab::agent\"}\n");
        unreadable.extend_from_slice(b"{\"delivered\":false,\"error\":\"gone\",\"pm_session_id\":\"pm\",\"ts\":\"2026-08-14T00:00:00Z\",\"window_id\":\"tab::agent\"}\n");
        unreadable.extend_from_slice(b"\xff not a row\n");
        unreadable.extend_from_slice(
            b"{\"operation_id\":\"33333333-3333-4333-8333-333333333333\",\"recorded_at\":\"2026-12-25T00:00:00Z\",\"event\":\"cancelled\",\"reason\":\"its sent row is lost\"}\n",
        );
        fs::write(messages_path(&path), &unreadable).unwrap();

        send(&path, FIRST, Some(900), None);
        send(&path, SECOND, None, None);
        acknowledge(&path, FIRST).unwrap();
        reply_to_pm_message(
            &path,
            "agent",
            FIRST,
            PmMessageOutcome::Accepted,
            None,
            at(60),
        )
        .unwrap();
        cancel_pm_message(&path, SECOND, "no longer needed", at(60)).unwrap();
        assert!(cancelled_pm_message(&path, SECOND).unwrap().is_some());
        assert!(take_overdue_pm_messages(&path, at(9_000))
            .unwrap()
            .is_empty());

        let page = list_pm_messages(&path, PmMessageFilter::All, 10, at(60)).unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.unreadable_rows, [1, 2, 3, 4]);
        assert_eq!(
            read_pm_message(&path, FIRST, at(60)).unwrap().state,
            PmMessageState::Accepted
        );
        assert!(fs::read(messages_path(&path))
            .unwrap()
            .starts_with(&unreadable));
    }

    fn hold(path: &Path, issue: u64, id: &str, text: &str) -> io::Result<PmMessage> {
        hold_pm_message(
            path,
            issue,
            &PmMessageRequest {
                operation_id: id.into(),
                target_window_id: String::new(),
                text: text.into(),
                reply_timeout_secs: Some(900),
                replaces: None,
            },
            at(0),
        )
    }

    fn state(path: &Path, id: &str) -> PmMessageState {
        read_pm_message(path, id, at(20)).unwrap().state
    }

    /// Issue #9163 AC-1 to AC-3. Every call reads the files again, as a
    /// restarted gwt does.
    #[test]
    fn a_kept_message_reaches_the_next_agent_of_its_issue_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        assert!(take_held_pm_messages(&path, 7, "agent", || true, at(0))
            .unwrap()
            .is_empty());
        let text = "Rebase\nthen run the tests";
        assert_eq!(
            hold(&path, 7, FIRST, text).unwrap().state,
            PmMessageState::Held
        );
        hold(&path, 7, FIRST, text).unwrap();
        assert_eq!(rows(&path), 1, "asking again keeps one message");
        assert!(hold(&path, 8, FIRST, text).is_err());
        assert!(hold(&path, 7, "../escape", text).is_err());
        assert!(hold(&path, 7, SECOND, &"x".repeat(PM_HELD_MESSAGE_CHARS + 1)).is_err());
        assert!(!read_pm_message(&path, FIRST, at(9_000)).unwrap().overdue);
        let elsewhere = dir.path().join("other/pm-delivery-receipts.jsonl");
        for (path, issue) in [(&path, 70), (&elsewhere, 7)] {
            assert!(
                take_held_pm_messages(path, issue, "stranger", || true, at(5))
                    .unwrap()
                    .is_empty()
            );
        }

        let taken = take_held_pm_messages(&path, 7, "agent", || true, at(10)).unwrap();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].text, text);
        for session in ["agent", "next-agent"] {
            assert!(take_held_pm_messages(&path, 7, session, || true, at(11))
                .unwrap()
                .is_empty());
        }
        assert!(issues_with_held_pm_messages(&path).unwrap().is_empty());
        let message = read_pm_message(&path, FIRST, at(20)).unwrap();
        assert_eq!(message.state, PmMessageState::AwaitingReply);
        assert_eq!(message.target_session_id.as_deref(), Some("agent"));
        assert_eq!(message.reply_deadline, Some(at(910)));
        assert!(cancel_pm_message(&path, FIRST, "too late", at(20)).is_err());
        let reply = |session| {
            reply_to_pm_message(
                &path,
                session,
                FIRST,
                PmMessageOutcome::Accepted,
                None,
                at(30),
            )
        };
        assert!(reply("next-agent").is_err());
        assert_eq!(reply("agent").unwrap().state, PmMessageState::Accepted);
    }

    #[test]
    fn kept_messages_that_do_not_fit_wait_for_the_next_hand_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        hold(&path, 7, FIRST, &"a".repeat(PM_HELD_MESSAGE_CHARS)).unwrap();
        hold(&path, 7, SECOND, "b").unwrap();
        for id in [FIRST, SECOND] {
            let taken = take_held_pm_messages(&path, 7, "agent", || true, at(10)).unwrap();
            assert_eq!(taken.len(), 1);
            assert_eq!(taken[0].operation_id, id);
        }
    }

    /// Issue #9163 AC-4.
    #[test]
    fn a_kept_message_ends_with_its_issue_or_its_cancellation() {
        const THIRD: &str = "33333333-3333-4333-8333-333333333333";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        hold(&path, 7, FIRST, "for a closed Issue").unwrap();
        hold(&path, 8, SECOND, "cancelled").unwrap();
        hold(&path, 9, THIRD, "for an open Issue").unwrap();
        cancel_pm_message(&path, SECOND, "changed my mind", at(5)).unwrap();
        for _ in 0..2 {
            drop_held_pm_messages(&path, |issue| issue == 7, at(6)).unwrap();
        }
        assert_eq!(rows(&path), 5, "each end is recorded once");
        assert_eq!(state(&path, FIRST), PmMessageState::NotNeeded);
        assert_eq!(state(&path, SECOND), PmMessageState::Cancelled);
        assert_eq!(state(&path, THIRD), PmMessageState::Held);
        assert_eq!(issues_with_held_pm_messages(&path).unwrap(), [9]);
        for issue in [7, 8] {
            assert!(take_held_pm_messages(&path, issue, "agent", || true, at(7))
                .unwrap()
                .is_empty());
        }
        let waiting = list_pm_messages(&path, PmMessageFilter::Undelivered, 10, at(8)).unwrap();
        assert_eq!(waiting.total, 1);
        assert_eq!(waiting.messages[0].operation_id, THIRD);
    }

    /// Issue #9163: what is recorded as handed over is given to the agent, and
    /// what is not stays kept.
    #[test]
    fn a_kept_message_is_neither_lost_nor_given_to_a_session_that_lost_the_issue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        hold(&path, 7, FIRST, "rebase").unwrap();
        assert!(take_held_pm_messages(&path, 7, "replaced", || false, at(5))
            .unwrap()
            .is_empty());
        assert_eq!(state(&path, FIRST), PmMessageState::Held);

        // A text that cannot be removed: a folder stands in its place.
        hold(&path, 8, SECOND, "cancelled").unwrap();
        let stuck = text_path(&path, 8, SECOND);
        fs::remove_file(&stuck).unwrap();
        fs::create_dir(&stuck).unwrap();
        fs::write(stuck.join("in the way"), "").unwrap();
        assert!(cancel_pm_message(&path, SECOND, "changed my mind", at(6)).is_err());
        let taken = take_held_pm_messages(&path, 7, "agent", || true, at(7)).unwrap();
        assert_eq!(taken.len(), 1);
        assert_eq!(state(&path, FIRST), PmMessageState::AwaitingReply);

        // Cancelling again also removes the text that outlived the first time.
        fs::remove_dir_all(&stuck).unwrap();
        fs::write(&stuck, "cancelled").unwrap();
        cancel_pm_message(&path, SECOND, "changed my mind", at(8)).unwrap();
        assert!(!stuck.exists());
    }
}
