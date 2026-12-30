//! What a paired phone sees of its one project besides the terminals: the
//! talk with the project's PM, the questions that wait for the person, and the
//! tasks (Issue #6476, FR-001, FR-013).
//!
//! These values belong to the phone's page alone. The page is served apart
//! from gwt and may be older or newer than this gwt, so it gets no type of the
//! PC's own screens. Nothing here grants access: the caller names the project
//! that the phone's session is authorized for.

use std::sync::{Arc, RwLock};

use gwt_core::{
    decision_queue::{DecisionItem, FEEDBACK_TARGET_PREFIX, SHORTENED},
    pm_change::ChangeRow,
    repo_hash::ProjectKey,
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{
    mobile_connection::{MobileAuthorization, MobileConnection, PeerBinding},
    mobile_host::person::ToSign,
    mobile_presence::{Answering, Assertion},
    mobile_screen::{MobileScreenRequest, ScreenFiles, ScreenUpload},
    pm_conversation::{PmConversationMessage, PmConversationRole},
    HomeProjectConversationView, SideTaskState, SideTaskView,
};

/// The newest messages a phone gets, and the longest part of each.
const MESSAGES: usize = 50;
const TEXT_CHARS: usize = 8_000;
/// The longest question that a phone shows in full.
const WHOLE_BYTES: usize = 64 * 1024;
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MobilePm {
    Ready,
    /// The provider's limit is reached. It may not say until when.
    Limit {
        until: Option<UtcTimestamp>,
    },
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileMessage {
    pub id: String,
    /// The PM wrote it, not the person.
    pub pm: bool,
    pub text: String,
    pub at: Option<String>,
    /// The PM cannot read it yet; gwt keeps it for the PM.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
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
    /// It lets gwt carry something out or publish something, so it is
    /// answered on the computer, or by the person this phone belongs to.
    pub on_computer: bool,
    /// The person may answer it here after all, once they showed that it is
    /// them ([`look`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub in_person: bool,
}

/// All that a question says which lets gwt act or publish, as on the computer.
/// The person reads it before they answer with their passkey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileWhole {
    /// The question and how often it was opened.
    pub id: String,
    /// Names all of this. An answer is for what this names and nothing else.
    pub shown: String,
    pub question: String,
    pub parts: Vec<MobilePart>,
    pub options: Vec<MobileOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobilePart {
    pub name: &'static str,
    pub text: String,
    /// A record to be read letter by letter: no mark in it is a decoration.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub exact: bool,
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

/// What a phone asks of its project. It names no project: that is the
/// session's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileAsk {
    Tell { text: String },
    Choose { question: String, option: usize },
    Answer { question: String, text: String },
    Later { question: String },
}

/// What a phone asks to answer a question that only its person may answer
/// there. The project and the phone are the session's.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobilePersonAsk {
    /// All that the question says now.
    Look { question: String },
    /// The person chose. What shall they unlock?
    Sign {
        question: String,
        shown: String,
        option: usize,
    },
    Answer {
        question: String,
        shown: String,
        option: usize,
        said: Assertion,
    },
    /// The phone made a passkey to answer with from now on.
    Passkey { id: String, key: String },
    /// That passkey works.
    Offered { said: Assertion },
}

/// What the phone hears on the way to an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "told", rename_all = "snake_case")]
pub enum MobileTold {
    Question {
        whole: MobileWhole,
        /// This phone has a passkey that counts here.
        passkey: bool,
    },
    Sign(ToSign),
    /// The computer's own window asks now, and shows this number.
    Asking {
        code: String,
    },
    /// The passkey counts from now on.
    Allowed,
    Refused {
        reason: String,
    },
}

/// What gwt does for an admitted ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MobileDeed {
    Tell(String),
    Answer { question: String, text: String },
    Later { question: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MobileRefusal {
    #[error("This question no longer waits for an answer.")]
    Gone,
    #[error("Answer this one on your computer.")]
    OnComputer,
    #[error("This question says something else by now. Read it again.")]
    Changed,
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
    /// On the way to an answer that only the phone's person may give there.
    Person(Box<MobilePersonRequest>),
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

/// One step to an answer by the phone's person. An answer itself has its outcome
/// as every other ask has; all else goes to `told`.
#[derive(Clone)]
pub struct MobilePersonRequest {
    pub access: MobileAccess,
    pub client_id: String,
    pub id: u64,
    pub ask: MobilePersonAsk,
    pub told: mpsc::Sender<(u64, MobileTold)>,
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

/// Questions whose answer makes gwt act or publish.
fn on_computer(item: &DecisionItem) -> bool {
    item.confirms.is_some()
        || item.rule.is_some()
        || item.target.starts_with("pm-operation:")
        || item.target.starts_with(FEEDBACK_TARGET_PREFIX)
}

fn shortened(text: &str) -> String {
    match text.char_indices().nth(TEXT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn message(message: &PmConversationMessage) -> MobileMessage {
    MobileMessage {
        id: message.id.clone(),
        pm: message.role == PmConversationRole::Assistant,
        text: shortened(&message.text),
        at: message.timestamp.clone(),
        waits: false,
    }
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

fn question(item: &DecisionItem) -> MobileQuestion {
    let changed = item.changed.as_ref().map(|card| card.summary());
    let why = [&item.detail_text, &changed, &item.reason]
        .into_iter()
        .flatten()
        .find(|text| !text.is_empty())
        .unwrap_or(&item.materials);
    MobileQuestion {
        id: opening(item),
        question: item.question.clone(),
        why: if *why == item.question {
            String::new()
        } else {
            shortened(why)
        },
        issue: item.issue,
        at: item.created_at,
        options: options(item),
        later: item.deferred_seq.is_some(),
        on_computer: on_computer(item),
        in_person: whole(item).is_some(),
    }
}

/// What a question that lets gwt act says in full. `None` when a phone cannot
/// show all of it, or when it can be answered without this.
fn whole(item: &DecisionItem) -> Option<MobileWhole> {
    if !on_computer(item) || item.options.is_empty() || item.materials.contains(SHORTENED) {
        return None;
    }
    // What AI may do is decided at the computer (FR-055).
    if item.rule.is_some() {
        return None;
    }
    let changed = item.changed.as_ref();
    let mut parts = Vec::new();
    let mut part = |name, text: String| {
        if !text.is_empty() {
            let exact = matches!(name, "Exact request" | "On record" | "What it is about");
            parts.push(MobilePart { name, text, exact });
        }
    };
    let ran = item.is_pm_change();
    if let Some(card) = changed {
        for change in &card.changes {
            let lines = [&card.place]
                .into_iter()
                .filter(|place| !place.is_empty())
                .cloned()
                .chain(card.effect.clone())
                .chain(change.rows.iter().map(ChangeRow::line))
                .chain(change.reason.iter().map(|why| format!("Why: {why}")));
            let name = if ran { "Changed" } else { "What it does" };
            part(name, lines.collect::<Vec<_>>().join("\n"));
        }
        if card.older > 0 {
            part(
                "Older changes",
                format!("{}, in the record below", card.older),
            );
        }
    }
    let own = |text: &Option<String>| text.clone().unwrap_or_default();
    part("More about it", own(&item.detail_text));
    if item.materials != item.question {
        let name = match (item.confirms.is_some(), changed.is_some()) {
            (true, _) => "Exact request",
            (false, true) => "On record",
            (false, false) => "What it is about",
        };
        part(name, item.materials.clone());
    }
    if let Some(end) = item.earlier.last() {
        match (&end.answer, &end.withdrawal) {
            (Some(answer), _) => part("Answer you took back", answer.text.clone()),
            (None, Some(gone)) => part("The PM had taken it back", gone.reason.clone()),
            (None, None) => {}
        }
    }
    part("Recommended", own(&item.recommendation));
    part("Why", own(&item.reason));
    part("Speaks against it", own(&item.against));
    part("Still unknown", own(&item.unknowns));
    part("Impact", own(&item.impact));
    part("Waiting", own(&item.owner));
    let whole = MobileWhole {
        id: opening(item),
        shown: item.shown(),
        question: item.question.clone(),
        parts,
        options: options(item),
    };
    // Never cut: the person must see every part of what they allow.
    serde_json::to_vec(&whole)
        .is_ok_and(|bytes| bytes.len() <= WHOLE_BYTES)
        .then_some(whole)
}

/// What a phone shows of the question it names, for its person to answer.
pub fn look(question: &str, waiting: &[DecisionItem]) -> Result<MobileWhole, MobileRefusal> {
    let item = waiting
        .iter()
        .find(|item| opening(item) == question)
        .ok_or(MobileRefusal::Gone)?;
    whole(item).ok_or(MobileRefusal::OnComputer)
}

/// An answer to a question that lets gwt act. It counts only with the person's
/// own passkey, which signs all of this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonAnswer {
    /// The question's record.
    pub decision: String,
    /// The question as the phone names it.
    pub question: String,
    pub shown: String,
    /// As the computer's screens send a pressed option.
    pub text: String,
}

impl PersonAnswer {
    /// Check a choice against what waits. Only an option can be chosen, and
    /// only of the question as the phone showed it.
    pub fn new(
        question: &str,
        shown: &str,
        option: usize,
        waiting: &[DecisionItem],
    ) -> Result<Self, MobileRefusal> {
        let whole = look(question, waiting)?;
        if whole.shown != shown {
            return Err(MobileRefusal::Changed);
        }
        let item = waiting
            .iter()
            .find(|item| opening(item) == question)
            .ok_or(MobileRefusal::Gone)?;
        let picked = item.options.get(option).ok_or(MobileRefusal::Gone)?;
        Ok(Self {
            decision: item.id.clone(),
            question: whole.id,
            shown: whole.shown,
            text: pressed(option, picked),
        })
    }

    pub fn answering<'a>(&'a self, project: &'a ProjectKey, device: &'a str) -> Answering<'a> {
        Answering {
            project: project.as_str(),
            device,
            question: &self.question,
            content: self.shown.as_bytes(),
            answer: &self.text,
        }
    }
}

/// As the PC's screens send a pressed option.
fn pressed(option: usize, picked: &str) -> String {
    format!("{}. {picked}", option + 1)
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
        let messages: Vec<_> = view
            .conversation
            .iter()
            .flat_map(|page| page.older_messages.iter().chain(&page.latest.messages))
            .collect();
        Some(Self {
            pm: match &view.pm_limit {
                Some(limit) => MobilePm::Limit {
                    until: limit.returns_at,
                },
                None if view.pm_window_id.is_some() => MobilePm::Ready,
                None => MobilePm::Stopped,
            },
            messages: messages[messages.len().saturating_sub(MESSAGES)..]
                .iter()
                .map(|said| message(said))
                .chain(
                    view.held
                        .iter()
                        .filter(|held| !held.access_ended)
                        .map(|held| MobileMessage {
                            id: held.id.clone(),
                            pm: false,
                            text: shortened(&held.text),
                            at: Some(held.at.clone()),
                            waits: true,
                        }),
                )
                .collect(),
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
        })
    }
}

/// The name of a question for the phone. One that the person took up again gets
/// another, so that an answer to what was open before does not settle it.
fn opening(item: &DecisionItem) -> String {
    match item.earlier.len() {
        0 => item.id.clone(),
        times => format!("{}#{times}", item.id),
    }
}

/// Check an answer from one of the computer's own screens on the phone, which
/// name a question by its record. `None` is "decide later".
pub fn answer_to(
    decision: &str,
    text: Option<String>,
    waiting: &[DecisionItem],
) -> Result<MobileDeed, MobileRefusal> {
    let item = waiting
        .iter()
        .find(|item| item.id == decision)
        .ok_or(MobileRefusal::Gone)?;
    let question = opening(item);
    match text {
        Some(text) => MobileAsk::Answer { question, text },
        None => MobileAsk::Later { question },
    }
    .admit(waiting)
}

impl MobileAsk {
    /// Check an ask against the questions that wait in the phone's project.
    pub fn admit(self, waiting: &[DecisionItem]) -> Result<MobileDeed, MobileRefusal> {
        let find = |id: &str| {
            let item = waiting
                .iter()
                .find(|item| opening(item) == id)
                .ok_or(MobileRefusal::Gone)?;
            if on_computer(item) {
                return Err(MobileRefusal::OnComputer);
            }
            Ok(item)
        };
        // Words only: a key press goes to a terminal, as its own command.
        let written = |text: String| {
            let words: String = text
                .chars()
                .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                .collect();
            match words.trim() {
                "" => Err(MobileRefusal::Empty),
                words if words.chars().count() > SENT_CHARS => Err(MobileRefusal::TooLong),
                words => Ok(words.to_owned()),
            }
        };
        Ok(match self {
            Self::Tell { text } => MobileDeed::Tell(written(text)?),
            Self::Choose { question, option } => {
                let item = find(&question)?;
                let picked = item.options.get(option).ok_or(MobileRefusal::Gone)?;
                let text = pressed(option, picked);
                let question = item.id.clone();
                MobileDeed::Answer { question, text }
            }
            Self::Answer { question, text } => {
                let question = find(&question)?.id.clone();
                let text = written(text)?;
                MobileDeed::Answer { question, text }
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
    use gwt_core::decision_queue::QueueSnapshot;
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
            started_at_ms: None,
            window_id: None,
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

    #[test]
    fn a_phone_sees_only_its_own_project() {
        let project = ProjectKey::parse(PROJECT).unwrap();
        let other = ProjectKey::parse("fedcba9876543210").unwrap();
        let tasks = [task(PROJECT, 1), task(other.as_str(), 2)];
        assert!(MobileProjectView::new(&other, &view(Vec::new()), &tasks).is_none());
        let seen = MobileProjectView::new(&project, &view(Vec::new()), &tasks).unwrap();
        assert_eq!(seen.pm, MobilePm::Stopped);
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
            seen.questions[3].why, "Update gwt by itself: Off → On",
            "decision-queue FR-033"
        );
        let places: Vec<_> = seen.questions.iter().map(|item| item.on_computer).collect();
        assert_eq!(places, [false, true, true, true]);
    }

    /// FR-034: starting work and one exact operation are allowed at the
    /// computer alone, whatever the question is about.
    #[test]
    fn a_question_that_lets_gwt_act_is_answered_at_the_computer() {
        let scope =
            json!({"operation": "issue.monitor.first_order", "params_sha256": "0".repeat(64)});
        let waiting = [item(
            "start",
            json!({"kind": "pm_decision", "confirms": scope}),
        )];
        for ask in [
            json!({"ask": "choose", "question": "start", "option": 0}),
            json!({"ask": "answer", "question": "start", "text": "Start"}),
            json!({"ask": "later", "question": "start"}),
        ] {
            let ask = serde_json::from_value::<MobileAsk>(ask).unwrap();
            assert_eq!(ask.admit(&waiting), Err(MobileRefusal::OnComputer));
        }
        // Nor on the computer's own page, shown on a phone.
        for text in [Some("Start".to_owned()), None] {
            let refused = answer_to("start", text, &waiting);
            assert_eq!(refused, Err(MobileRefusal::OnComputer));
        }
        let project = ProjectKey::parse(PROJECT).unwrap();
        let seen = MobileProjectView::new(&project, &view(waiting.to_vec()), &[]).unwrap();
        assert!(seen.questions[0].on_computer);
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

    /// FR-056: what a phone allows is shown there in full, or not answered
    /// there at all.
    #[test]
    fn a_question_that_lets_gwt_act_is_shown_whole_to_its_person() {
        let scope =
            json!({"operation": "issue.monitor.first_order", "params_sha256": "0".repeat(64)});
        let asked = json!({
            "confirms": scope, "materials": "issue 19, exactly", "reason": "It is next.",
            "against": "It takes a day.",
            "changed": {"place": "this project", "effect": "Work starts", "changes": [{
                "at": "2026-12-26T06:00:00Z", "reason": "You asked",
                "rows": [{"label": "Start", "before": "No", "after": "Yes"}]}]},
        });
        let waiting = [item("start", asked.clone()), item("name", json!({}))];
        let seen = look("start", &waiting).unwrap();
        let text: Vec<_> = seen
            .parts
            .iter()
            .map(|part| (part.name, part.text.as_str()))
            .collect();
        assert_eq!(
            text,
            [
                (
                    "What it does",
                    "this project\nWork starts\nStart: No → Yes\nWhy: You asked"
                ),
                ("Exact request", "issue 19, exactly"),
                ("Recommended", "Rename"),
                ("Why", "It is next."),
                ("Speaks against it", "It takes a day."),
            ]
        );
        assert_eq!(seen.options.len(), 2);
        let exact: Vec<_> = seen.parts.iter().map(|part| part.exact).collect();
        assert_eq!(exact, [false, true, false, false, false]);
        let mut again = item("start", asked.clone());
        again.earlier = serde_json::from_value(json!([{
            "answer": {"text": "2. Rename", "by": "user", "answered_at": "2026-12-26T06:00:00Z"},
            "reopened_at": "2026-12-26T06:01:00Z",
        }]))
        .unwrap();
        let took_back = whole(&again).unwrap().parts;
        assert!(took_back
            .iter()
            .any(|part| part.name == "Answer you took back" && part.text == "2. Rename"));
        // A report that a yes publishes, word for word.
        let report = whole(&item(
            "send",
            json!({"target": "feedback:1", "materials": "It is **slow**"}),
        ));
        let report = report.unwrap().parts;
        assert!(report
            .iter()
            .any(|part| part.exact && part.text == "It is **slow**"));
        // The others are answered as before.
        assert_eq!(look("name", &waiting), Err(MobileRefusal::OnComputer));
        assert_eq!(look("old", &waiting), Err(MobileRefusal::Gone));

        let with = |change: serde_json::Value| {
            let mut all = asked.clone();
            all.as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            [item("start", all)]
        };
        for (cut, why) in [
            (
                json!({"materials": "a\n… [shortened]"}),
                "a part is missing",
            ),
            (json!({"materials": "a".repeat(WHOLE_BYTES)}), "too long"),
            (json!({"options": []}), "nothing to choose"),
            (
                json!({"rule": {"original": "Go on", "scope": "project",
                    "rule": {"kind": "go_ahead", "text": "Go on"}}}),
                "what AI may do is decided at the computer",
            ),
        ] {
            assert_eq!(
                look("start", &with(cut)),
                Err(MobileRefusal::OnComputer),
                "{why}"
            );
        }

        let choose = |shown: &str, option, now: &[DecisionItem]| {
            PersonAnswer::new("start", shown, option, now)
        };
        let answer = choose(&seen.shown, 1, &waiting).unwrap();
        assert_eq!(answer.text, "2. Rename");
        assert_eq!(choose(&seen.shown, 2, &waiting), Err(MobileRefusal::Gone));
        // The phone shows what it said before.
        assert_eq!(
            choose(
                &seen.shown,
                1,
                &with(json!({"materials": "issue 19 and 20"}))
            ),
            Err(MobileRefusal::Changed)
        );
    }

    #[test]
    fn an_ask_is_checked_against_what_waits() {
        let waiting = [
            item("name", json!({})),
            item("send", json!({"target": "feedback:1"})),
        ];
        let ask = |value| {
            serde_json::from_value::<MobileAsk>(value)
                .unwrap()
                .admit(&waiting)
        };
        assert_eq!(
            ask(json!({"ask": "choose", "question": "name", "option": 1})),
            Ok(MobileDeed::Answer {
                question: "name".into(),
                text: "2. Rename".into()
            })
        );
        assert_eq!(
            ask(json!({"ask": "tell", "text": "  How far\u{1b}\r are we? "})),
            Ok(MobileDeed::Tell("How far are we?".into()))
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
                json!({"ask": "choose", "question": "send", "option": 0}),
                MobileRefusal::OnComputer,
            ),
            (
                json!({"ask": "answer", "question": "send", "text": "Yes"}),
                MobileRefusal::OnComputer,
            ),
            (
                json!({"ask": "later", "question": "send"}),
                MobileRefusal::OnComputer,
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
            json!({"ask": "approve", "question": "send"}),
        ] {
            assert!(serde_json::from_value::<MobileAsk>(wrong).is_err());
        }
    }
}
