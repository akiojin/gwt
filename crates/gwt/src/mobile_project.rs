//! What a paired phone sees of its one project besides the terminals: the
//! talk with the project's PM, the questions that wait for the person, and the
//! tasks (Issue #6476, FR-001, FR-013).
//!
//! These values belong to the phone's page alone. The page is served apart
//! from gwt and may be older or newer than this gwt, so it gets no type of the
//! PC's own screens. Nothing here grants access: the caller names the project
//! that the phone's session is authorized for.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use gwt_core::{
    decision_queue::{AnsweredBy, AnsweredDecision, DecisionItem, FEEDBACK_TARGET_PREFIX},
    repo_hash::ProjectKey,
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{
    board_remote::markdown_tree::{markdown_to_tree, MarkdownBlock, MarkdownInline},
    mobile_connection::{MobileAuthorization, MobileConnection, PeerBinding},
    mobile_screen::{MobileScreenRequest, ScreenFiles, ScreenUpload},
    mobile_sure::{before_the_yes, option_of},
    pm_conversation::{PmConversationAvailability, PmConversationMessage, PmConversationRole},
    pm_hold::PmHold,
    pm_words::{PmWords, SentState},
    HomeProjectConversationView, SideTaskState, SideTaskView,
};

/// The newest messages a phone gets, and the longest part of each.
const MESSAGES: usize = 50;
const TEXT_CHARS: usize = 8_000;
/// The longest message or answer a phone may send.
const SENT_CHARS: usize = 8_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename = "mobile_project")]
pub struct MobileProjectView {
    pub pm: MobilePm,
    pub messages: Vec<MobileMessage>,
    pub questions: Vec<MobileQuestion>,
    /// Why the questions could not be read; then the list may be incomplete.
    pub problem: Option<String>,
    pub tasks: Vec<MobileTask>,
    /// The PM's own terminal, while it runs. Always sent, as `pm_asks`.
    pub pm_window: Option<String>,
    /// The PM waits for an answer in its terminal, and reads nothing before.
    /// Always sent: without it the page has to guess, as with an earlier gwt.
    pub pm_asks: Option<MobilePmAsks>,
    /// The PM is in the middle of a turn.
    pub working: bool,
    /// Which run of gwt knows what was said, see [`crate::pm_words::run`].
    pub run: String,
    /// Why the PM's messages are not in `messages`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub talk_problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobilePmAsks {
    /// The terminal to open.
    pub window: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MobilePm {
    Ready,
    /// The provider's limit is reached. It may not say until when.
    Limit {
        until: Option<UtcTimestamp>,
    },
    /// Its terminal is on the way.
    Starting,
    /// Its tool has to be signed in to again.
    SignedOut {
        tool: String,
    },
    /// No account of its tool can go on with this conversation.
    NoAccount {
        detail: String,
    },
    Stopped {
        /// Why it could not be started, if that was tried.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// What became of a message of the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileSent {
    Sending,
    Arrived,
    /// The PM's own conversation holds it.
    Read,
    Lost,
    Unsure,
    Refused,
}

impl From<SentState> for MobileSent {
    fn from(state: SentState) -> Self {
        match state {
            SentState::Sending => Self::Sending,
            SentState::Arrived => Self::Arrived,
            SentState::Lost => Self::Lost,
            SentState::Unsure => Self::Unsure,
            SentState::Refused => Self::Refused,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileMessage {
    pub id: String,
    /// The PM wrote it, not the person.
    pub pm: bool,
    /// The person did not write it to this PM: the overall PM passed it on, or
    /// gwt wrote it. Always sent, so that the page knows this gwt says so.
    pub passed_on: bool,
    pub text: String,
    /// `text` of the PM as it is drawn, when that is more than plain words.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tree: Vec<MarkdownBlock>,
    /// The question that `text` answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    pub at: Option<String>,
    /// The PM cannot read it yet; gwt keeps it for the PM.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
    /// Absent for the PM's words and for the answer to a question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent: Option<MobileSent>,
    /// What the phone called it when it sent it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Why it was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileQuestion {
    pub id: String,
    pub question: String,
    pub why: String,
    pub issue: Option<u64>,
    pub at: UtcTimestamp,
    pub options: Vec<MobileOption>,
    pub later: bool,
    /// What to ask once more before the first option is sent, because nobody
    /// can take it back. That option then needs [`MobileAsk::Choose::sure`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sure: Option<&'static str>,
    /// What stands behind Details, as on the card of the computer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<MobileFact>,
    /// The words are what the person allows, so the page shows them as they are,
    /// with no link in place of an address. Always sent: a page knows by it
    /// that this gwt takes every answer.
    pub exact: bool,
    /// For a page from before `exact`, which cannot ask once more or show all
    /// of it: it leaves this question to the computer.
    pub on_computer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileFact {
    pub label: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileOption {
    pub label: String,
    pub effect: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileTask {
    pub issue: Option<u64>,
    pub title: String,
    pub state: SideTaskState,
    /// The terminal to open, while the task has one.
    pub window: Option<String>,
}

/// A file on its way to an agent, by the name gwt gave it when all of it had
/// arrived.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFile {
    pub upload_id: String,
    pub filename: String,
    pub size: u64,
}

/// What a phone asks of its project. It names no project: that is the
/// session's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileAsk {
    Tell {
        text: String,
        /// Files that this phone sent before.
        #[serde(default)]
        files: Vec<MobileFile>,
        /// The same when it is sent again, so that the PM gets it once.
        #[serde(default)]
        name: Option<String>,
    },
    /// The person is done with a message that did not get there.
    Forget {
        name: String,
    },
    Choose {
        question: String,
        option: usize,
        /// The person was asked once more, see [`MobileQuestion::sure`].
        #[serde(default)]
        sure: bool,
    },
    Answer {
        question: String,
        text: String,
    },
    Later {
        question: String,
    },
}

/// What gwt does for an admitted ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MobileDeed {
    Tell {
        text: String,
        files: Vec<MobileFile>,
        name: Option<String>,
    },
    Forget {
        name: String,
    },
    Answer {
        question: String,
        text: String,
    },
    Later {
        question: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MobileRefusal {
    #[error("This question no longer waits for an answer.")]
    Gone,
    /// What to ask the person once more.
    #[error("Nothing was sent yet. {0} Press its button to do it.")]
    NotSure(&'static str),
    #[error("Write something first.")]
    Empty,
    #[error("This is too long to send from a phone.")]
    TooLong,
}

/// A session's request to the runtime, for the project it is authorized for.
#[derive(Clone)]
pub enum MobileProjectRequest {
    /// Dropped unanswered when the project is not open any more.
    View {
        project: ProjectKey,
        reply: mpsc::Sender<MobileProjectView>,
    },
    Ask(Box<MobileAskRequest>),
    /// What a page of the computer's own screens asks from the phone.
    Screen(Box<MobileScreenRequest>),
    /// A file for one of those pages.
    ScreenUpload {
        access: MobileAccess,
        upload: Arc<ScreenUpload>,
    },
    /// The files those pages are made of.
    ScreenFiles {
        reply: mpsc::Sender<Arc<ScreenFiles>>,
    },
    /// The size a phone gave a terminal, already held to what is allowed.
    Resize {
        project: ProjectKey,
        window: String,
        cols: u16,
        rows: u16,
    },
}

impl std::fmt::Debug for MobileProjectRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileProjectRequest")
            .finish_non_exhaustive()
    }
}

/// One ask on its way to its effect. The phone hears of the outcome through
/// its own client queue, under `id`.
#[derive(Clone)]
pub struct MobileAskRequest {
    pub access: MobileAccess,
    pub client_id: String,
    pub id: u64,
    pub ask: MobileAsk,
}

/// The session behind an ask and the one project it may touch.
#[derive(Clone)]
pub struct MobileAccess {
    pub(crate) connection: Arc<MobileConnection>,
    pub(crate) peer: PeerBinding,
    pub(crate) project: ProjectKey,
}

impl MobileAccess {
    pub fn project(&self) -> &ProjectKey {
        &self.project
    }

    /// Which phone it is. This names it and allows nothing.
    pub fn device_id(&self) -> String {
        self.connection.device_id()
    }

    /// Repeat right before the effect: access may have ended on the way.
    pub fn is_open(&self, authority: &Arc<RwLock<MobileAuthorization>>, now: u64) -> bool {
        self.connection.belongs_to(authority)
            && self
                .connection
                .with_authorized_read(&self.project, &self.peer, || now, || Ok(()))
                .is_ok()
    }
}

fn shortened(text: &str) -> String {
    match text.char_indices().nth(TEXT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// The PM's words as gwt's own chat draws them. Empty for plain words.
fn drawn(text: &str) -> Vec<MarkdownBlock> {
    let tree = markdown_to_tree(text);
    let is_plain = |block: &MarkdownBlock| match block {
        MarkdownBlock::Paragraph { children } => children.iter().all(|part| {
            matches!(
                part,
                MarkdownInline::Text { .. } | MarkdownInline::SoftBreak
            )
        }),
        _ => false,
    };
    if tree.iter().all(is_plain) {
        Vec::new()
    } else {
        tree
    }
}

fn message(message: &PmConversationMessage, names: &HashMap<String, String>) -> MobileMessage {
    let pm = message.role == PmConversationRole::Assistant;
    let text = shortened(&message.text);
    MobileMessage {
        id: message.id.clone(),
        pm,
        passed_on: message.author.is_some(),
        tree: if pm { drawn(&text) } else { Vec::new() },
        text,
        about: None,
        at: message.timestamp.clone(),
        waits: false,
        sent: (!pm).then_some(MobileSent::Read),
        name: names.get(&message.id).cloned(),
        why: None,
    }
}

/// What the PM's conversation does not hold yet: what its terminal has, and
/// what gwt keeps for it.
fn unread(view: &HomeProjectConversationView) -> impl Iterator<Item = MobileMessage> + '_ {
    let mine = |id: String, text: &str, at: &str| MobileMessage {
        id,
        pm: false,
        passed_on: false,
        text: shortened(text),
        tree: Vec::new(),
        about: None,
        at: Some(at.to_owned()),
        waits: false,
        sent: None,
        name: None,
        why: None,
    };
    let sent = view.sent.iter().map(move |words| MobileMessage {
        sent: Some(words.state.into()),
        name: Some(words.id.clone()),
        why: words.why.clone(),
        ..mine(format!("sent:{}", words.id), &words.text, &words.at)
    });
    let held = view.held.iter().filter(|held| !held.access_ended);
    sent.chain(held.map(move |held| MobileMessage {
        waits: true,
        sent: Some(MobileSent::Arrived),
        name: view.names.get(&held.id).cloned(),
        ..mine(held.id.clone(), &held.text, &held.at)
    }))
}

fn pm_state(view: &HomeProjectConversationView) -> MobilePm {
    if let Some(limit) = &view.pm_limit {
        return MobilePm::Limit {
            until: limit.returns_at,
        };
    }
    match (&view.pm_hold, &view.pm_window_id) {
        (Some(PmHold::Starting), _) => MobilePm::Starting,
        (Some(PmHold::SignedOut { tool }), _) => MobilePm::SignedOut { tool: tool.clone() },
        (Some(PmHold::NoAccount { detail }), _) => MobilePm::NoAccount {
            detail: detail.clone(),
        },
        (Some(PmHold::Stopped { block }), None) => MobilePm::Stopped {
            reason: block.as_ref().map(|block| shortened(&block.reason)),
        },
        (_, Some(_)) => MobilePm::Ready,
        (_, None) => MobilePm::Stopped { reason: None },
    }
}

fn talk_problem(view: &HomeProjectConversationView) -> Option<String> {
    let latest = &view.conversation.as_ref()?.latest;
    let unreadable = matches!(
        latest.availability,
        PmConversationAvailability::Unsupported | PmConversationAvailability::Unavailable
    );
    unreadable.then(|| latest.detail.clone().unwrap_or_default())
}

/// An answer of the person, for the talk. An option was sent with its number.
fn answer(given: &AnsweredDecision) -> MobileMessage {
    let text = given.answer.text.as_str();
    let words = match text.split_once(". ") {
        Some((number, words)) if number.bytes().all(|byte| byte.is_ascii_digit()) => words,
        _ => text,
    };
    MobileMessage {
        id: format!("answer:{}", given.id),
        pm: false,
        passed_on: false,
        text: shortened(words),
        tree: Vec::new(),
        about: Some(shortened(&given.question)),
        at: Some(given.answer.answered_at.to_rfc3339_seconds()),
        waits: false,
        sent: None,
        name: None,
        why: None,
    }
}

/// What was said with the answers in between, as the chat on the computer has
/// it: a PM that starts anew has no messages, and the answers stay.
fn talk(view: &HomeProjectConversationView) -> Vec<MobileMessage> {
    let mut talk: Vec<_> = view
        .conversation
        .iter()
        .flat_map(|page| page.older_messages.iter().chain(&page.latest.messages))
        .map(|said| message(said, &view.names))
        .collect();
    let mut answers: Vec<_> = view
        .answered
        .iter()
        .filter(|given| given.answer.by == AnsweredBy::User)
        .collect();
    answers.sort_by_key(|given| given.answer.answered_at);
    for given in answers {
        // A message without a time stays with the one before it.
        let place = talk.iter().position(|said| {
            let at = said.at.as_deref().and_then(|at| at.parse().ok());
            at.is_some_and(|at: UtcTimestamp| at > given.answer.answered_at)
        });
        talk.insert(place.unwrap_or(talk.len()), answer(given));
    }
    talk.split_off(talk.len().saturating_sub(MESSAGES))
}

/// gwt's own cards carry the effect in the option: "Keep — ratify it".
fn options(item: &DecisionItem) -> Vec<MobileOption> {
    let recommended = item.recommendation.as_deref();
    item.options
        .iter()
        .enumerate()
        .map(|(index, option)| {
            let named = item
                .option_effects
                .get(index)
                .filter(|effect| !effect.is_empty());
            let (label, effect) = match (named, option.split_once(" — ")) {
                (Some(effect), _) => (option.as_str(), effect.as_str()),
                (None, Some((label, effect))) => (label, effect),
                (None, None) => (option.as_str(), ""),
            };
            MobileOption {
                label: label.to_owned(),
                effect: effect.to_owned(),
                recommended: recommended == Some(option.as_str()),
            }
        })
        .collect()
}

/// What the person has to know before they answer, and what stands behind
/// Details, both as on the card of the computer (`needs-you.js`): a phone must
/// not say less about what gwt would do.
fn told(item: &DecisionItem) -> (String, Vec<MobileFact>) {
    let text = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let happened = Some(&item.materials)
        .filter(|text| !text.is_empty() && **text != item.question)
        .cloned();
    let reason = text(&item.reason);
    // What others will read stands before the answer, not behind Details.
    let public = item.target.starts_with(FEEDBACK_TARGET_PREFIX);
    let changed = item.changed.as_ref().map(|card| {
        let place = (!card.place.is_empty()).then(|| format!("Where: {}", card.place));
        // Keep and Undo are for all of them.
        let count = changes(item);
        let all =
            (count > 1).then(|| format!("The newest of {count} changes. Details has the rest."));
        [all, Some(card.summary()), place].into_iter().flatten()
    });
    // Without a recommendation the reason is what a yes brings with it.
    let explains = item.changed.is_none() && item.recommendation.is_some();
    let lead = match changed {
        Some(lines) => Some(lines.collect::<Vec<_>>().join("\n")),
        None if public => happened.clone(),
        None => text(&item.detail_text)
            .or_else(|| reason.clone().filter(|_| explains))
            .or_else(|| happened.clone()),
    };
    let beside = reason
        .clone()
        .filter(|reason| !explains && lead.as_ref() != Some(reason));
    let record = match (&item.changed, &item.confirms) {
        (Some(_), Some(_)) => "Exact request",
        (Some(_), None) => "Exact record",
        (None, _) => "What happened",
    };
    let more = [
        (
            record,
            happened.filter(|text| lead.as_ref() != Some(text) && item.rule.is_none()),
        ),
        (
            "Why it is recommended",
            reason.filter(|reason| explains && lead.as_ref() != Some(reason)),
        ),
        ("Speaks against it", text(&item.against)),
        ("Still unknown", text(&item.unknowns)),
        ("Impact", text(&item.impact)),
    ];
    let more = more.into_iter().filter_map(|(label, text)| {
        let text = text?;
        Some(MobileFact { label, text })
    });
    let why = [lead, beside].into_iter().flatten().collect::<Vec<_>>();
    (why.join("\n\n"), more.collect())
}

fn question(item: &DecisionItem) -> MobileQuestion {
    let (why, more) = told(item);
    // As the card on the computer says it.
    let why = match item.asked_days_ago {
        Some(days) => format!("Asked {days} days ago. It may not matter any more. {why}"),
        None => why,
    };
    let sure = before_the_yes(item);
    let is_linked = why.contains("](");
    let exact = item.confirms.is_some()
        || item.changed.is_some()
        || item.target.starts_with(FEEDBACK_TARGET_PREFIX);
    MobileQuestion {
        id: opening(item),
        question: item.question.clone(),
        // Nothing of what the person allows is cut. A card holds 16 KiB.
        why: match exact {
            true => why.trim_end().to_owned(),
            false => shortened(why.trim_end()),
        },
        issue: item.issue,
        at: item.created_at,
        options: options(item),
        later: item.deferred_seq.is_some(),
        sure,
        more,
        exact,
        on_computer: sure.is_some() || changes(item) > 1 || (exact && is_linked),
    }
}

impl MobileProjectView {
    /// `None` when `view` is another project's than the phone's.
    pub fn new(
        project: &ProjectKey,
        view: &HomeProjectConversationView,
        tasks: &[SideTaskView],
    ) -> Option<Self> {
        if view.project_key != project.as_str() {
            return None;
        }
        Some(Self {
            pm: pm_state(view),
            messages: talk(view).into_iter().chain(unread(view)).collect(),
            working: view.pm_working,
            run: view.run.clone(),
            talk_problem: talk_problem(view),
            questions: view.decisions.iter().map(question).collect(),
            problem: view.error.clone(),
            tasks: tasks
                .iter()
                .filter(|task| task.project_key == project.as_str())
                .map(|task| MobileTask {
                    issue: task.issue_number,
                    title: task.title.clone(),
                    state: task.state,
                    window: task.window_id.clone(),
                })
                .collect(),
            pm_window: view.pm_window_id.clone(),
            pm_asks: match (&view.pm_hold, &view.pm_window_id) {
                (Some(PmHold::Asking { detail }), Some(window)) => Some(MobilePmAsks {
                    window: window.clone(),
                    detail: detail.as_deref().map(shortened),
                }),
                _ => None,
            },
        })
    }
}

/// How many changes of the PM a card is for.
fn changes(item: &DecisionItem) -> usize {
    (item.changed.as_ref()).map_or(0, |card| card.older + card.changes.len())
}

/// The name of a question for the phone. One that the person took up again gets
/// another, so that an answer to what was open before does not settle it. So
/// does a card that gained a change of the PM: Keep is for what was shown.
fn opening(item: &DecisionItem) -> String {
    let mut name = item.id.clone();
    if !item.earlier.is_empty() {
        name.push_str(&format!("#{}", item.earlier.len()));
    }
    let changes = changes(item);
    if changes > 1 {
        name.push_str(&format!("+{changes}"));
    }
    name
}

/// Words only: a key press goes to a terminal, as its own command.
fn words_of(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// Check an answer from one of the computer's own screens on the phone, which
/// name a question by its record. `None` is "decide later", and `sure` says
/// that the person was asked once more.
pub fn answer_to(
    decision: &str,
    text: Option<String>,
    sure: bool,
    waiting: &[DecisionItem],
) -> Result<MobileDeed, MobileRefusal> {
    let item = waiting
        .iter()
        .find(|item| item.id == decision)
        .ok_or(MobileRefusal::Gone)?;
    let question = opening(item);
    match text {
        Some(text) => match option_of(item, words_of(&text).trim()) {
            Some(option) => MobileAsk::Choose {
                question,
                option,
                sure,
            },
            None => MobileAsk::Answer { question, text },
        },
        None => MobileAsk::Later { question },
    }
    .admit(waiting)
}

impl MobileAsk {
    /// Check an ask against the questions that wait in the phone's project.
    pub fn admit(self, waiting: &[DecisionItem]) -> Result<MobileDeed, MobileRefusal> {
        let find = |id: &str| {
            waiting
                .iter()
                .find(|item| opening(item) == id)
                .ok_or(MobileRefusal::Gone)
        };
        let choose = |item: &DecisionItem, option: usize, sure: bool| {
            let picked = item.options.get(option).ok_or(MobileRefusal::Gone)?;
            if let Some(why) = before_the_yes(item).filter(|_| option == 0 && !sure) {
                return Err(MobileRefusal::NotSure(why));
            }
            // As the PC's screens send a pressed option.
            let text = format!("{}. {picked}", option + 1);
            let question = item.id.clone();
            Ok(MobileDeed::Answer { question, text })
        };
        let written = |text: String| match words_of(&text).trim() {
            "" => Err(MobileRefusal::Empty),
            words if words.chars().count() > SENT_CHARS => Err(MobileRefusal::TooLong),
            words => Ok(words.to_owned()),
        };
        Ok(match self {
            Self::Tell { text, files, name } => MobileDeed::Tell {
                text: match written(text) {
                    // A picture can say it all.
                    Err(MobileRefusal::Empty) if !files.is_empty() => String::new(),
                    text => text?,
                },
                files,
                name: name.filter(|name| PmWords::is_name(name)),
            },
            Self::Forget { name } => MobileDeed::Forget { name },
            Self::Choose {
                question,
                option,
                sure,
            } => choose(find(&question)?, option, sure)?,
            Self::Answer { question, text } => {
                let item = find(&question)?;
                let text = written(text)?;
                // Written out, an option is still that option.
                match option_of(item, &text) {
                    Some(option) => choose(item, option, false)?,
                    None => MobileDeed::Answer {
                        question: item.id.clone(),
                        text,
                    },
                }
            }
            Self::Later { question } => {
                let question = find(&question)?.id.clone();
                MobileDeed::Later { question }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pm_conversation::{HomeConversationPage, PmConversationSnapshot};
    use gwt_core::{decision_queue::QueueSnapshot, pm_change};
    use serde_json::json;

    const PROJECT: &str = "0123456789abcdef";

    fn item(id: &str, change: serde_json::Value) -> DecisionItem {
        let mut item = json!({
            "id": id, "issue": 19, "kind": "product", "target": id,
            "question": "Which name?", "materials": "Both fit.",
            "options": ["Keep — nothing changes", "Rename"],
            "recommendation": "Rename", "reason": "It is clearer.",
            "status": "open", "created_at": "2026-12-26T06:00:00Z",
        });
        item.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        serde_json::from_value(item).unwrap()
    }

    fn view(items: Vec<DecisionItem>) -> HomeProjectConversationView {
        let queue = QueueSnapshot {
            waiting_count: items.len(),
            items,
            ..QueueSnapshot::default()
        };
        HomeProjectConversationView::from_queue(PROJECT.into(), "gwt".into(), true, Ok(queue))
    }

    fn task(project: &str, number: u64) -> SideTaskView {
        SideTaskView {
            id: format!("{project}:{number}"),
            project_key: project.into(),
            issue_number: Some(number),
            title: format!("Task {number}"),
            state: SideTaskState::Waiting,
            recent: true,
            started_at_ms: None,
            window_id: None,
            agent_id: None,
            labels: Vec::new(),
            commits: None,
            record: None,
        }
    }

    #[test]
    fn a_message_that_waits_for_the_pm_is_shown_as_waiting() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let mut view = view(Vec::new());
        view.held = [("h1", false), ("h2", true)]
            .map(|(id, access_ended)| crate::overall_pm::delivery::Held {
                id: id.into(),
                at: "2026-12-26T10:00:00Z".into(),
                text: "Look at the footer".into(),
                access_ended,
            })
            .into();
        let seen = MobileProjectView::new(&project, &view, &[]).unwrap();
        let ids: Vec<_> = seen.messages.iter().map(|said| said.id.as_str()).collect();
        assert_eq!(ids, ["h1"], "what is not sent waits for nobody");
        assert!(seen.messages[0].waits && !seen.messages[0].pm);
    }

    // mobile-remote-access FR-058, AC-089
    #[test]
    fn a_message_says_whether_it_was_passed_on() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let mut view = view(Vec::new());
        let said: Vec<PmConversationMessage> = serde_json::from_value(json!([
            {"id": "mine", "role": "user", "text": "Look at the footer"},
            {"id": "passed", "role": "user", "text": "And the header", "author": "overall_pm"},
            {"id": "pm", "role": "assistant", "text": "Done"},
        ]))
        .unwrap();
        view.conversation = Some(HomeConversationPage {
            latest: PmConversationSnapshot {
                conversation_id: None,
                availability: PmConversationAvailability::Ready,
                messages: said,
                detail: None,
            },
            older_messages: Vec::new(),
            has_older: false,
            work: Vec::new(),
            asking: None,
        });
        let seen = MobileProjectView::new(&project, &view, &[]).unwrap();
        let passed: Vec<_> = serde_json::to_value(&seen.messages)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|said| said["passed_on"].clone())
            .collect();
        assert_eq!(passed, [json!(false), json!(true), json!(false)]);
    }

    #[test]
    fn a_pm_that_asks_in_its_terminal_says_where_and_the_answers_stay() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let mut view = view(Vec::new());
        assert_eq!(
            MobileProjectView::new(&project, &view, &[])
                .unwrap()
                .pm_asks,
            None
        );
        view.pm_window_id = Some("a::pm".into());
        view.pm_hold = Some(PmHold::Asking {
            detail: Some("Approval needed".into()),
        });
        let given = |id: &str, by: &str, at: &str| {
            json!({"id": id, "question": "Which name?", "issue": 19,
                "answer": {"text": "2. Rename", "by": by, "answered_at": at}})
        };
        view.answered = serde_json::from_value(json!([
            given("late", "user", "2026-12-26T09:00:00Z"),
            given("pm", "pm", "2026-12-26T08:30:00Z"),
            given("early", "user", "2026-12-26T08:00:00Z"),
        ]))
        .unwrap();
        let seen =
            serde_json::to_value(MobileProjectView::new(&project, &view, &[]).unwrap()).unwrap();
        assert_eq!(
            seen["pm_asks"],
            json!({"window": "a::pm", "detail": "Approval needed"})
        );
        assert_eq!(
            seen["messages"],
            json!([
                {"id": "answer:early", "pm": false, "text": "Rename", "about": "Which name?", "at": "2026-12-26T08:00:00Z", "passed_on": false},
                {"id": "answer:late", "pm": false, "text": "Rename", "about": "Which name?", "at": "2026-12-26T09:00:00Z", "passed_on": false},
            ])
        );
    }

    #[test]
    fn a_phone_sees_only_its_own_project() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let other = ProjectKey::parse("fedcba9876543210").unwrap();
        let tasks = [task(PROJECT, 1), task(other.as_str(), 2)];
        assert!(MobileProjectView::new(&other, &view(Vec::new()), &tasks).is_none());
        let seen = MobileProjectView::new(&project, &view(Vec::new()), &tasks).unwrap();
        assert_eq!(seen.pm, MobilePm::Stopped { reason: None });
        assert_eq!(seen.tasks.len(), 1);
        assert_eq!(seen.tasks[0].issue, Some(1));
    }

    #[test]
    fn a_question_shows_its_options_and_where_it_is_answered() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let items = vec![
            item("name", json!({})),
            item("send", json!({"target": "feedback:1"})),
            item(
                "settings",
                json!({"target": "pm-operation:update.settings.set"}),
            ),
            item(
                "newer settings",
                json!({"target": "pm-operation:update.settings.set", "changed": {"place": "gwt on this computer",
                    "changes": [{"at": "2026-12-26T06:00:00Z", "attempt_id": "a",
                        "rows": [{"label": "Update gwt by itself", "before": "Off", "after": "On"}]}]}}),
            ),
        ];
        let seen = MobileProjectView::new(&project, &view(items), &[]).unwrap();
        let sent = serde_json::to_value(&seen).unwrap();
        assert_eq!(sent["kind"], "mobile_project");
        assert_eq!(
            sent["questions"][0]["options"],
            json!([
                {"label": "Keep", "effect": "nothing changes", "recommended": false},
                {"label": "Rename", "effect": "", "recommended": true},
            ])
        );
        assert_eq!(sent["questions"][0]["why"], "It is clearer.");
        assert_eq!(
            seen.questions[3].why,
            "Update gwt by itself: Off → On\nWhere: gwt on this computer\n\nIt is clearer.",
            "decision-queue FR-033"
        );
        assert_eq!(
            sent["questions"][0]["more"],
            json!([{"label": "What happened", "text": "Both fit."}])
        );
        // A page from before it leaves to the computer what is asked twice.
        let places: Vec<_> = seen.questions.iter().map(|item| item.on_computer).collect();
        assert_eq!(places, [false, true, false, false]);
        assert!(sent["questions"][1]["sure"].is_string());
        assert!(sent["questions"][0].get("sure").is_none());
    }

    /// The card that gwt itself writes when the PM asks for `operation`.
    fn approval(operation: &str, params: serde_json::Value) -> DecisionItem {
        let intent = gwt_core::pm_authorization::OperationIntent {
            operation: operation.into(),
            params,
        };
        let target = format!("pm-confirm:{operation}:0");
        let change = pm_change::asked(
            operation,
            &intent.params,
            &json!(null),
            Some("It has the fix you waited for"),
            Vec::new(),
        );
        let mut card = pm_change::ChangeCard::new(operation, 0);
        card.effect = Some("What it lets happen.".into());
        card.add(change);
        item(
            "ask",
            json!({"kind": "pm_decision", "target": target, "changed": card,
                "confirms": intent.scope().unwrap(), "recommendation": null,
                "materials": "- version: 9.188.0", "reason": "It runs once.",
                "options": ["Approve — run it once", "Decline — do not run it"]}),
        )
    }

    fn ask(value: serde_json::Value) -> MobileAsk {
        serde_json::from_value(value).unwrap()
    }

    /// FR-065: every question of the computer is answered on a phone, and the
    /// person reads there what a yes lets happen.
    #[test]
    fn a_question_that_lets_gwt_act_is_answered_on_a_phone() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let waiting = [approval("update.download", json!({"version": "9.188.0"}))];
        let seen = MobileProjectView::new(&project, &view(waiting.to_vec()), &[]).unwrap();
        let shown = &seen.questions[0];
        assert!(shown.exact && !shown.on_computer && shown.sure.is_none());
        assert_eq!(
            shown.why,
            "What it lets happen.\nVersion: \"9.188.0\"\nWhy: It has the fix you waited for\nWhere: gwt on this computer\n\nIt runs once."
        );
        assert_eq!(
            serde_json::to_value(&shown.more).unwrap(),
            json!([{"label": "Exact request", "text": "- version: 9.188.0"}])
        );
        let yes = MobileDeed::Answer {
            question: "ask".into(),
            text: "1. Approve — run it once".into(),
        };
        let choose = ask(json!({"ask": "choose", "question": "ask", "option": 0}));
        assert_eq!(choose.admit(&waiting), Ok(yes.clone()));
        // The computer's own page, shown on a phone, answers it as well.
        let text = Some("1. Approve — run it once".to_owned());
        assert_eq!(answer_to("ask", text, false, &waiting), Ok(yes));
        assert!(matches!(
            answer_to("ask", None, false, &waiting),
            Ok(MobileDeed::Later { .. })
        ));
        for (id, change) in [
            (
                "start",
                json!({"kind": "pm_decision", "confirms": {"operation": "issue.monitor.first_order", "params_sha256": "0"}}),
            ),
            (
                "undo",
                json!({"target": "pm-operation:update.settings.set"}),
            ),
        ] {
            let waiting = [item(id, change)];
            let choose = ask(json!({"ask": "choose", "question": id, "option": 0}));
            assert!(choose.admit(&waiting).is_ok(), "{id}");
        }
    }

    /// FR-065: what nobody can take back is asked once more, on both ways, and
    /// by gwt itself: a page that does not ask gets nothing done.
    #[test]
    fn what_cannot_be_taken_back_needs_a_second_yes() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        for (card, yes) in [
            (
                approval("pm.theme.delete", json!({"number": 7})),
                "1. Approve — run it once",
            ),
            (
                item(
                    "ask",
                    json!({"target": "feedback:1", "options": ["Send — file it", "Keep it local"]}),
                ),
                "1. Send — file it",
            ),
        ] {
            let waiting = [card];
            let seen = MobileProjectView::new(&project, &view(waiting.to_vec()), &[]).unwrap();
            let why = seen.questions[0].sure.expect("it is asked once more");
            assert!(seen.questions[0].on_computer, "for an earlier page");
            let refused = Err(MobileRefusal::NotSure(why));
            let choose = |option: usize, sure: bool| {
                ask(json!({"ask": "choose", "question": "ask", "option": option, "sure": sure}))
                    .admit(&waiting)
            };
            assert_eq!(choose(0, false), refused);
            let written = ask(json!({"ask": "answer", "question": "ask", "text": yes}));
            assert_eq!(written.admit(&waiting), refused);
            // What sends a report also takes a plain yes.
            for word in ["Yes.", "はい", "send it"] {
                let public = waiting[0].target.starts_with(FEEDBACK_TARGET_PREFIX);
                let said = ask(json!({"ask": "answer", "question": "ask", "text": word}));
                assert_eq!(said.admit(&waiting) == refused, public, "{word}");
                let on_screen = answer_to("ask", Some(word.into()), false, &waiting);
                assert_eq!(on_screen == refused, public, "{word}");
            }
            let agreed = answer_to("ask", Some("は\u{7}い".into()), true, &waiting);
            if waiting[0].target.starts_with(FEEDBACK_TARGET_PREFIX) {
                assert_eq!(answer_to("ask", Some(yes.into()), true, &waiting), agreed);
            }
            let on_screen = |sure| answer_to("ask", Some(yes.into()), sure, &waiting);
            assert_eq!(on_screen(false), refused);
            for given in [choose(0, true), on_screen(true)] {
                let text = yes.to_owned();
                let question = "ask".to_owned();
                assert_eq!(given, Ok(MobileDeed::Answer { question, text }));
            }
            assert!(choose(1, false).is_ok(), "a no changes nothing");
        }
    }

    /// FR-059: more at once is one press, as in the settings on the phone. With
    /// anything beside it, the card is asked twice.
    #[test]
    fn only_a_card_for_tasks_at_once_alone_needs_one_press() {
        let twice = |params| before_the_yes(&approval("settings.machine.set", params)).is_some();
        assert!(!twice(json!({"worker_count": 5})));
        assert!(!twice(json!({"lower_when_busy": true, "worker_count": 32})));
        for params in [
            json!({"speed": "fast"}),
            json!({"worker_count": 5, "speed": "fast"}),
            json!({"worker_count": 5, "terminal_shell": "/bin/sh"}),
            json!({"worker_count": 33}),
        ] {
            assert!(twice(params.clone()), "{params}");
        }
    }

    /// An address in what the person allows is not hidden behind other words,
    /// and a page that would hide it leaves the question to the computer.
    #[test]
    fn what_the_person_allows_is_shown_as_it_is() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let text = "Post this: [the log](https://example.com/secret)";
        let waiting = vec![item(
            "post",
            json!({"kind": "pm_decision", "materials": text, "recommendation": null,
                "confirms": {"operation": "issue.monitor.outside_issue", "params_sha256": "0"}}),
        )];
        let seen = MobileProjectView::new(&project, &view(waiting), &[]).unwrap();
        let shown = &seen.questions[0];
        assert!(shown.why.contains(text), "{}", shown.why);
        assert!(shown.exact && shown.on_computer && shown.sure.is_none());
    }

    /// Keep is for the changes that the phone showed, not for one that came
    /// while the person was reading.
    #[test]
    fn an_answer_is_for_the_changes_the_phone_showed() {
        let card = |times: usize| {
            let run = json!({"at": "2026-12-26T06:00:00Z", "rows": []});
            [item(
                "keep",
                json!({"target": "pm-operation:update.settings.set",
                    "changed": {"place": "", "changes": vec![run; times]}}),
            )]
        };
        let project = ProjectKey::parse(PROJECT).unwrap();
        let shown = MobileProjectView::new(&project, &view(card(1).to_vec()), &[]).unwrap();
        let keep = json!({"ask": "choose", "question": shown.questions[0].id, "option": 0});
        assert!(ask(keep.clone()).admit(&card(1)).is_ok());
        let two = MobileProjectView::new(&project, &view(card(2).to_vec()), &[]).unwrap();
        assert!(two.questions[0].on_computer, "an earlier page shows one");
        assert_eq!(ask(keep).admit(&card(2)), Err(MobileRefusal::Gone));
    }

    /// The person took the question up again on the computer, so an answer to
    /// what the phone showed before does not settle it.
    #[test]
    fn an_answer_is_for_the_opening_the_phone_showed() {
        let end = json!({"answer": null, "reopened_at": "2026-12-26T10:00:00Z"});
        let before = [item("name", json!({}))];
        let again = [item("name", json!({"earlier": [end]}))];
        let project = ProjectKey::parse(PROJECT).unwrap();
        let shown = |waiting: &[DecisionItem]| {
            let seen = MobileProjectView::new(&project, &view(waiting.to_vec()), &[]).unwrap();
            seen.questions[0].id.clone()
        };
        let (old, new) = (shown(&before), shown(&again));
        assert_eq!(old, "name");
        for ask in ["choose", "answer", "later"] {
            let sent = |question: &str| {
                let mut value = json!({"ask": ask, "question": question});
                match ask {
                    "choose" => value["option"] = json!(0),
                    "answer" => value["text"] = json!("Keep it"),
                    _ => {}
                }
                serde_json::from_value::<MobileAsk>(value).unwrap()
            };
            assert_eq!(sent(&old).admit(&again), Err(MobileRefusal::Gone));
            assert!(matches!(
                sent(&new).admit(&again),
                Ok(MobileDeed::Answer { question, .. } | MobileDeed::Later { question })
                    if question == "name"
            ));
        }
    }

    #[test]
    fn an_ask_is_checked_against_what_waits() {
        let waiting = [
            item("name", json!({})),
            item("send", json!({"target": "feedback:1"})),
        ];
        let ask = |value| ask(value).admit(&waiting);
        assert_eq!(
            ask(json!({"ask": "choose", "question": "name", "option": 1})),
            Ok(MobileDeed::Answer {
                question: "name".into(),
                text: "2. Rename".into()
            })
        );
        assert_eq!(
            ask(json!({"ask": "tell", "text": "  How far\u{1b}\r are we? "})),
            Ok(MobileDeed::Tell {
                text: "How far are we?".into(),
                files: Vec::new(),
                name: None,
            })
        );
        let file = json!({"upload_id": "u1", "filename": "a.png", "size": 5});
        assert_eq!(
            ask(json!({"ask": "tell", "text": " ", "files": [file]})),
            Ok(MobileDeed::Tell {
                text: String::new(),
                files: vec![MobileFile {
                    upload_id: "u1".into(),
                    filename: "a.png".into(),
                    size: 5,
                }],
                name: None,
            }),
            "a picture alone"
        );
        assert_eq!(
            ask(json!({"ask": "later", "question": "name"})),
            Ok(MobileDeed::Later {
                question: "name".into()
            })
        );
        for (value, refusal) in [
            (
                json!({"ask": "choose", "question": "name", "option": 2}),
                MobileRefusal::Gone,
            ),
            (
                json!({"ask": "choose", "question": "old", "option": 0}),
                MobileRefusal::Gone,
            ),
            (
                json!({"ask": "choose", "question": "other project's", "option": 0}),
                MobileRefusal::Gone,
            ),
            (
                json!({"ask": "answer", "question": "name", "text": " "}),
                MobileRefusal::Empty,
            ),
            (
                json!({"ask": "tell", "text": "x".repeat(SENT_CHARS + 1)}),
                MobileRefusal::TooLong,
            ),
        ] {
            assert_eq!(ask(value.clone()), Err(refusal), "{value}");
        }
        for wrong in [
            json!({"ask": "tell", "text": "Hi", "project": "fedcba9876543210"}),
            json!({"ask": "tell", "text": "Hi", "files": [{"source": "native_path", "path": "/etc/hosts"}]}),
            json!({"ask": "approve", "question": "send"}),
        ] {
            assert!(serde_json::from_value::<MobileAsk>(wrong).is_err());
        }
    }
}
