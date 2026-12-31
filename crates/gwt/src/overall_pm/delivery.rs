//! What still has to reach a PM, one queue for all of them.
//!
//! Which owner messages are due is written in the conversation record; the
//! queue adds the notices and what was already handed out. Writers are any gwt
//! process. The app is the only one that hands out: it claims a delivery and
//! types it into the PM's pane when that PM is free, the owner's words first.
//! A PM that is not running keeps its deliveries until it is (FR-028).

use std::{collections::HashMap, io, path::PathBuf};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use super::{
    conversation::{self, now, with_lock},
    directory, read_json,
    record::{self, Conversation},
    write_json,
};

/// How long a PM that is free may take to begin the turn of what it was
/// handed. After that the pane most likely lost it.
const UNSEEN_SECONDS: i64 = 120;
/// How often one delivery is handed out. A PM whose hooks report nothing would
/// otherwise get the same words forever.
const HANDOUTS: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content {
    /// The owner's own words, exactly as recorded.
    Owner { message_id: String, text: String },
    /// What the owner said in a project's own channel while its PM could not
    /// take it, because its provider's quota was used up.
    Channel {
        text: String,
        /// The phone it was written on. Absent for words from this computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phone: Option<String>,
        /// The access of that phone was ended before the PM got the words.
        /// They stay to be seen and taken back, and no PM is handed them.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        access_ended: bool,
    },
    /// gwt tells the PM that something waits for it. What it is comes with the
    /// turn the notice starts.
    Notice {
        text: String,
        /// The owner message this takes back.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        takes_back: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    /// The project key of the PM that gets it.
    pub to: String,
    pub at: String,
    #[serde(flatten)]
    pub content: Content,
    /// Set before it is typed into the pane. An owner message stays in the
    /// queue until its turn is seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed_at: Option<String>,
    /// The PM session it was handed to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default)]
    pub handouts: u8,
}

impl Delivery {
    pub fn owner_message(&self) -> Option<&str> {
        match &self.content {
            Content::Owner { message_id, .. } => Some(message_id),
            Content::Channel { .. } | Content::Notice { .. } => None,
        }
    }

    /// The owner's own words go before what gwt has to say.
    pub fn is_from_owner(&self) -> bool {
        !matches!(self.content, Content::Notice { .. })
    }

    /// What is typed into the pane.
    pub fn prompt(&self) -> io::Result<String> {
        match &self.content {
            Content::Owner { text, .. } | Content::Channel { text, .. } => Ok(format!("{text}\r")),
            Content::Notice { text, .. } => {
                crate::pm_registry::protected_pm_delivery_prompt(&self.id, text)
            }
        }
    }

    /// Whether a PM may still be handed this.
    fn may_go_out(&self) -> bool {
        !matches!(
            self.content,
            Content::Channel {
                access_ended: true,
                ..
            }
        )
    }

    fn take_back_from_pane(&mut self) {
        self.handed_at = None;
        self.session = None;
    }

    fn is_unseen_since(&self, at: UtcTimestamp) -> bool {
        self.handouts < HANDOUTS
            && self
                .handed_at
                .as_deref()
                .and_then(UtcTimestamp::parse_rfc3339)
                .is_some_and(|handed| handed.timestamp() + UNSEEN_SECONDS <= at.timestamp())
    }
}

fn path() -> PathBuf {
    directory().join("deliveries.json")
}

pub(super) fn read() -> io::Result<Vec<Delivery>> {
    Ok(read_json(&path())?.unwrap_or_default())
}

/// Change the queue. The caller holds the conversation lock.
pub(super) fn change<T>(change: impl FnOnce(&mut Vec<Delivery>) -> T) -> io::Result<T> {
    let mut queue = read()?;
    let before = queue.clone();
    let result = change(&mut queue);
    if queue != before {
        write_json(&path(), &queue)?;
    }
    Ok(result)
}

fn new(to: &str, content: Content) -> Delivery {
    Delivery {
        id: uuid::Uuid::new_v4().to_string(),
        to: to.to_owned(),
        at: now(),
        content,
        handed_at: None,
        session: None,
        handouts: 0,
    }
}

/// Which PM an undelivered message is for.
fn receiver<'a>(project: &'a Option<String>, home: &'a str) -> &'a str {
    project.as_deref().unwrap_or(home)
}

fn follows(queue: &[Delivery], conversation: &Conversation, home: &str) -> bool {
    let due = &conversation.undelivered;
    let mut entries = 0;
    for entry in queue {
        let Some(id) = entry.owner_message() else {
            continue;
        };
        entries += 1;
        if !due
            .iter()
            .any(|(message, project)| message == id && receiver(project, home) == entry.to)
        {
            return false;
        }
    }
    entries == due.len()
}

/// Make the owner messages in the queue the ones the record says are due. The
/// caller holds the conversation lock.
pub(super) fn follow_record(home: &str) -> io::Result<()> {
    let conversation = record::conversation()?;
    change(|queue| {
        if follows(queue, &conversation, home) {
            return;
        }
        let due = &conversation.undelivered;
        queue.retain(|entry| {
            entry.owner_message().is_none_or(|id| {
                due.iter()
                    .any(|(message, project)| message == id && receiver(project, home) == entry.to)
            })
        });
        for (id, project) in due {
            let to = receiver(project, home);
            let queued = queue
                .iter()
                .any(|entry| entry.to == to && entry.owner_message() == Some(id));
            if let (false, Some(message)) = (queued, conversation.message(id)) {
                queue.push(new(
                    to,
                    Content::Owner {
                        message_id: id.clone(),
                        text: message.delivered(),
                    },
                ));
            }
        }
    })
}

/// Wake a PM. The same notice is not queued twice.
pub(super) fn push_notice(to: &str, text: &str, takes_back: Option<&str>) -> io::Result<()> {
    let content = Content::Notice {
        text: text.into(),
        takes_back: takes_back.map(str::to_owned),
    };
    change(|queue| {
        let waiting = queue.iter().any(|delivery| {
            delivery.to == to && delivery.handed_at.is_none() && delivery.content == content
        });
        if !waiting {
            queue.push(new(to, content));
        }
    })
}

/// What this notice asks for was done before it was handed out. The caller
/// holds the conversation lock.
pub(super) fn take_back_notice(to: &str, text: &str) -> io::Result<()> {
    change(|queue| {
        queue.retain(|delivery| {
            delivery.to != to
                || delivery.handed_at.is_some()
                || !matches!(&delivery.content, Content::Notice { text: other, .. } if other == text)
        });
    })
}

/// What has not been handed to its PM yet, in the order it should.
pub fn waiting() -> io::Result<Vec<Delivery>> {
    Ok(in_order(read()?))
}

fn in_order(mut queue: Vec<Delivery>) -> Vec<Delivery> {
    queue.retain(|delivery| delivery.handed_at.is_none() && delivery.may_go_out());
    queue.sort_by_key(|delivery| !delivery.is_from_owner());
    queue
}

/// What the app acts on: what waits, and what a PM was handed long ago without
/// beginning on it.
#[derive(Debug, Clone, Default)]
pub struct Due {
    pub waiting: Vec<Delivery>,
    pub unseen: Vec<Delivery>,
}

pub fn due(at: UtcTimestamp) -> io::Result<Due> {
    if let Some(home) = super::load()?.home_key {
        if !follows(&read()?, &*record::conversation()?, &home) {
            with_lock(|| follow_record(&home))?;
        }
    }
    Ok(due_of(read()?, at))
}

/// What was said in the projects' own channels. It is handed out whether the
/// overall PM is on or not; the rest of the queue belongs to the overall PM.
pub fn due_in_channels(at: UtcTimestamp) -> io::Result<Due> {
    let mut queue = read()?;
    queue.retain(|delivery| matches!(delivery.content, Content::Channel { .. }));
    Ok(due_of(queue, at))
}

fn due_of(queue: Vec<Delivery>, at: UtcTimestamp) -> Due {
    let unseen = queue
        .iter()
        .filter(|delivery| delivery.is_unseen_since(at) && delivery.may_go_out())
        .cloned()
        .collect();
    Due {
        waiting: in_order(queue),
        unseen,
    }
}

/// What this PM has not begun on for `seconds` or more: when the oldest came,
/// how many there are, and whether the owner's words are among them.
pub(super) fn kept_waiting(
    key: &str,
    at: UtcTimestamp,
    seconds: i64,
) -> io::Result<Option<(UtcTimestamp, usize, bool)>> {
    let old: Vec<(UtcTimestamp, bool)> = read()?
        .iter()
        .filter(|delivery| delivery.to == key && delivery.may_go_out())
        .filter_map(|delivery| {
            let came = UtcTimestamp::parse_rfc3339(&delivery.at)?;
            (at.whole_seconds_since(came) >= seconds).then(|| (came, delivery.is_from_owner()))
        })
        .collect();
    let oldest = old.iter().map(|(came, _)| *came).min();
    Ok(oldest.map(|oldest| (oldest, old.len(), old.iter().any(|(_, owner)| *owner))))
}

/// Whether the owner's words wait for this PM.
pub fn owner_waits_for(key: &str) -> bool {
    waiting().is_ok_and(|waiting| {
        waiting
            .iter()
            .any(|delivery| delivery.to == key && delivery.is_from_owner())
    })
}

/// Words said in a project's channel that its PM has not been given yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Held {
    pub id: String,
    pub at: String,
    pub text: String,
    /// It came from a phone whose access was ended since, so it is not sent.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub access_ended: bool,
}

/// The phone behind some words, and whether it may still act.
pub struct FromPhone {
    pub device_id: String,
    pub still_allowed: Box<dyn Fn() -> bool + Send>,
}

/// Keep what the owner said to one project's PM until that PM can take it.
/// Words of a phone are kept only while it may act: [`end_phone`] takes the
/// same lock, so none slip in behind it.
pub fn hold(key: &str, text: &str, from: Option<&FromPhone>) -> io::Result<Held> {
    let text = text.trim_end_matches('\r');
    if text.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the message is empty",
        ));
    }
    with_lock(|| {
        if from.is_some_and(|phone| !(phone.still_allowed)()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "This phone may not send any more.",
            ));
        }
        change(|queue| {
            let delivery = new(
                key,
                Content::Channel {
                    text: text.into(),
                    phone: from.map(|phone| phone.device_id.clone()),
                    access_ended: false,
                },
            );
            let held = Held {
                id: delivery.id.clone(),
                at: delivery.at.clone(),
                text: text.into(),
                access_ended: false,
            };
            queue.push(delivery);
            held
        })
    })
}

/// The person ended the access of this phone. What it left for a PM is handed
/// to nobody any more.
pub fn end_phone(device_id: &str) -> io::Result<()> {
    let of_phone = |delivery: &Delivery| {
        matches!(&delivery.content, Content::Channel { phone: Some(phone), access_ended: false, .. }
            if phone == device_id)
    };
    if !path().exists() {
        return Ok(());
    }
    with_lock(|| {
        if !read()?.iter().any(of_phone) {
            return Ok(());
        }
        change(|queue| {
            for delivery in queue.iter_mut().filter(|delivery| of_phone(delivery)) {
                if let Content::Channel { access_ended, .. } = &mut delivery.content {
                    *access_ended = true;
                }
            }
        })
    })
}

/// The held words by project key, oldest first.
pub fn held() -> io::Result<HashMap<String, Vec<Held>>> {
    let mut held: HashMap<String, Vec<Held>> = HashMap::new();
    for delivery in read()? {
        if let (
            Content::Channel {
                text, access_ended, ..
            },
            None,
        ) = (delivery.content, delivery.handed_at)
        {
            held.entry(delivery.to).or_default().push(Held {
                id: delivery.id,
                at: delivery.at,
                text,
                access_ended,
            });
        }
    }
    Ok(held)
}

/// Take back held words that were not handed out. The caller holds the
/// conversation lock.
pub(super) fn drop_held(id: &str) -> io::Result<bool> {
    change(|queue| {
        let before = queue.len();
        queue.retain(|delivery| {
            delivery.id != id
                || delivery.handed_at.is_some()
                || !matches!(delivery.content, Content::Channel { .. })
        });
        queue.len() != before
    })
}

/// Take a delivery to type it into the pane of `session`. Nothing comes back
/// when it was taken back or handed out in the meantime.
pub fn claim(id: &str, session: &str) -> io::Result<Option<Delivery>> {
    with_lock(|| {
        change(|queue| {
            let delivery = queue.iter_mut().find(|delivery| {
                delivery.id == id && delivery.handed_at.is_none() && delivery.may_go_out()
            })?;
            delivery.handed_at = Some(now());
            delivery.session = Some(session.to_owned());
            delivery.handouts = delivery.handouts.saturating_add(1);
            Some(delivery.clone())
        })
    })
}

/// The pane took it. A notice has done its work; the owner's words stay until
/// the PM begins on them.
pub fn written(id: &str) -> io::Result<()> {
    with_lock(|| {
        change(|queue| {
            queue.retain(|delivery| delivery.id != id || delivery.owner_message().is_some());
        })
    })
}

/// It never reached the PM, so it waits again. `typed_in` says that the pane
/// had taken it, which counts against [`HANDOUTS`].
pub fn release(id: &str, typed_in: bool) -> io::Result<()> {
    with_lock(|| {
        change(|queue| {
            for delivery in queue.iter_mut().filter(|delivery| delivery.id == id) {
                delivery.take_back_from_pane();
                if !typed_in {
                    delivery.handouts = delivery.handouts.saturating_sub(1);
                }
            }
        })
    })
}

/// A new session of this PM started. What an earlier one was handed and never
/// began on waits again. The caller holds the conversation lock.
pub(super) fn release_from_other_sessions(key: &str, session: &str) -> io::Result<()> {
    change(|queue| {
        for delivery in queue.iter_mut().filter(|delivery| {
            delivery.to == key
                && delivery
                    .session
                    .as_deref()
                    .is_some_and(|other| other != session)
        }) {
            delivery.take_back_from_pane();
            delivery.handouts = 0;
        }
    })
}

/// The messages handed to this PM that `prompt` holds, and what else it says.
/// A provider may join several prompts into one, each on lines of its own.
pub(super) fn begun_by(key: &str, prompt: &str) -> io::Result<(Vec<String>, String)> {
    let mut handed: Vec<Delivery> = read()?
        .into_iter()
        .filter(|entry| {
            entry.to == key && entry.handed_at.is_some() && entry.owner_message().is_some()
        })
        .collect();
    handed.sort_by(|left, right| left.handed_at.cmp(&right.handed_at));
    let words = |entry: &Delivery| match &entry.content {
        Content::Owner { text, .. } => conversation::normalized(text),
        Content::Channel { .. } | Content::Notice { .. } => String::new(),
    };
    let id = |entry: &Delivery| entry.owner_message().unwrap_or_default().to_owned();
    let mut rest = conversation::normalized(prompt);
    if let Some(entry) = handed.iter().find(|entry| words(entry) == rest) {
        return Ok((vec![id(entry)], String::new()));
    }
    rest = conversation::unwrapped(&rest);
    let mut begun = Vec::new();
    for entry in &handed {
        if let Some(without) = without_lines(&rest, &words(entry)) {
            begun.push(id(entry));
            rest = without;
        }
    }
    Ok((begun, rest.trim().to_owned()))
}

/// `text` without its first occurrence of `part` as whole lines.
pub(super) fn without_lines(text: &str, part: &str) -> Option<String> {
    let start = text.match_indices(part).map(|(at, _)| at).find(|at| {
        let end = at + part.len();
        (*at == 0 || text.as_bytes()[at - 1] == b'\n')
            && (end == text.len() || text.as_bytes()[end] == b'\n')
    })?;
    Some(format!("{}{}", &text[..start], &text[start + part.len()..]))
}
