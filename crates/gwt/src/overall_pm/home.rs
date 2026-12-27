//! What Home shows of the conversation with the overall PM.

use std::{io, path::PathBuf};

use gwt_core::decision_queue::DecisionItem;
use serde::Serialize;

use super::{
    conversation,
    record::{self, Author, Message},
};
use crate::{
    board_remote::markdown_tree::{markdown_to_tree, MarkdownBlock},
    pm_conversation::{HomeConversationPage, PmConversationAuthor, PmConversationRole},
};

const PAGE: usize = 50;
const UNREADABLE: &str = "The decision queue could not be read.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PmState {
    Running,
    Starting,
    Stopped,
}

/// One open project as the app knows it.
#[derive(Debug, Clone)]
pub struct Project {
    pub key: String,
    pub name: String,
    pub root: PathBuf,
    pub pm_running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    /// It waits for that project's PM to be free or to start.
    Queued,
    Delivered,
    /// The project is not open.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Target {
    pub project_key: String,
    pub name: String,
    /// The theme's Issue number, once that project's PM recorded one.
    pub theme: Option<String>,
    pub state: TargetState,
    /// Why it still waits, when it is not only for the PM's current turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    pub project_key: String,
    /// The PM's own message, when it is known which one it is.
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Decision {
    pub project_key: String,
    pub name: String,
    pub decision: DecisionItem,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Attachment {
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: String,
    pub at: String,
    pub author: Author,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_tree: Option<Vec<MarkdownBlock>>,
    pub cancelled: bool,
    /// The files that came with it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    pub sent_to: Vec<Target>,
    pub candidates: Vec<Target>,
    pub source: Option<Source>,
    pub decision: Option<Decision>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Unreadable {
    pub project_key: String,
    pub name: String,
    pub reason: String,
}

/// The `all` part of the Home reply. It is absent while the overall PM is off.
#[derive(Debug, Clone, Serialize)]
pub struct HomeOverallView {
    pub pm_state: PmState,
    /// The overall PM waits for its provider's quota.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pm_limit: Option<crate::pm_limit::PmLimit>,
    /// Any other reason why it does not answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pm_hold: Option<crate::pm_hold::PmHold>,
    pub replying: bool,
    /// When the overall PM went on without its earlier conversation, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub new_conversations: Vec<crate::pm_registry::PmNewConversation>,
    pub messages: Vec<Entry>,
    pub before: Option<String>,
    pub waiting_total: usize,
    /// The overall PM's own questions, answered like those of a project
    /// (decision-queue FR-026). It is no project, so `projects` leaves it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<Box<crate::HomeProjectConversationView>>,
    pub unreadable: Vec<Unreadable>,
    pub error: Option<String>,
}

impl HomeOverallView {
    /// Tie this chat to one project's channel: name what the overall PM passed
    /// on there, and find the PM's own message a summary comes from.
    pub fn tie_to_channel(&mut self, project: &str, page: &mut HomeConversationPage) {
        let Ok(record) = record::conversation() else {
            return;
        };
        let mut channel: Vec<_> = page.messages_mut().collect();
        for message in record.messages.iter().filter(|message| {
            message.author == Author::Owner
                && message.sent_to.iter().any(|sent| sent.project == project)
        }) {
            let words = message.delivered();
            let arrived = channel.iter_mut().find(|shown| {
                shown.role == PmConversationRole::User
                    && shown.author.is_none()
                    && shown.timestamp.as_ref().is_none_or(|at| *at >= message.at)
                    && conversation::normalized(&shown.text) == words
            });
            if let Some(shown) = arrived {
                shown.author = Some(PmConversationAuthor::OverallPm);
            }
        }
        for entry in &mut self.messages {
            let Some(source) = entry.source.as_mut().filter(|s| s.project_key == project) else {
                continue;
            };
            let outcome = record
                .message(&entry.id)
                .iter()
                .flat_map(|message| &message.sources)
                .find_map(|id| record.outcome(id));
            source.message_id = outcome.and_then(|outcome| {
                let said = channel.iter().rev().find(|shown| {
                    shown.role == PmConversationRole::Assistant
                        && conversation::normalized(&shown.text) == outcome.text
                })?;
                Some(said.id.clone())
            });
        }
    }
}

/// Read one page for Home. Nothing here fails as a whole: what cannot be read
/// is named, and the rest is shown.
pub fn read(
    projects: &[Project],
    pm_state: PmState,
    replying: bool,
    before: Option<&str>,
) -> HomeOverallView {
    let mut view = HomeOverallView {
        pm_state,
        pm_limit: None,
        pm_hold: None,
        replying,
        new_conversations: new_conversations(),
        messages: Vec::new(),
        before: None,
        waiting_total: 0,
        own: None,
        unreadable: Vec::new(),
        error: None,
    };
    let mut until = None;
    match page(projects, before) {
        Ok((entries, earlier, lost, end)) => {
            view.messages = entries;
            view.before = earlier;
            until = end;
            if lost > 0 {
                view.error = Some(format!("{lost} entries of the record could not be read."));
            }
        }
        Err(error) => view.error = Some(error.to_string()),
    }
    let from = view
        .before
        .as_ref()
        .and(view.messages.first())
        .map(|entry| entry.at.clone());
    let own = own_questions();
    for project in projects.iter().chain(own.as_ref()) {
        let queue = crate::pm_current::load_decisions(&project.root);
        if own.as_ref().is_some_and(|own| own.key == project.key) {
            let mut asked = crate::HomeProjectConversationView::from_queue(
                project.key.clone(),
                project.name.clone(),
                false,
                queue.clone().ok_or_else(|| UNREADABLE.to_string()),
            );
            asked.trim_for_home();
            view.own = Some(Box::new(asked));
        }
        let Some(queue) = queue else {
            view.unreadable.push(Unreadable {
                project_key: project.key.clone(),
                name: project.name.clone(),
                reason: UNREADABLE.into(),
            });
            continue;
        };
        view.waiting_total += queue.waiting_count;
        let answered = gwt_core::decision_queue::list(&project.root, None, true)
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.answer.is_some() && item.kind.reaches_user());
        for item in queue
            .items
            .into_iter()
            .chain(answered)
            .chain(queue.withdrawn)
        {
            // A decision stands where it was raised, on that page only. One that
            // waits is on the first page however old it is. One that was taken
            // back stands where that happened, so that it is told there.
            let taken_back = item.withdrawal.as_ref().map(|ended| ended.withdrawn_at);
            let at = taken_back.unwrap_or(item.created_at).to_rfc3339_millis();
            let waits_here = item.answer.is_none() && taken_back.is_none() && before.is_none();
            if !waits_here
                && (from.as_ref().is_some_and(|from| at < *from)
                    || until.as_ref().is_some_and(|until| at >= *until))
            {
                continue;
            }
            view.messages.push(Entry {
                id: item.id.clone(),
                at,
                author: Author::Pm,
                text: item.question.clone(),
                text_tree: None,
                cancelled: false,
                attachments: Vec::new(),
                sent_to: Vec::new(),
                candidates: Vec::new(),
                source: None,
                decision: Some(Decision {
                    project_key: project.key.clone(),
                    name: project.name.clone(),
                    decision: item,
                }),
            });
        }
    }
    view.messages.sort_by(|left, right| left.at.cmp(&right.at));
    view
}

fn new_conversations() -> Vec<crate::pm_registry::PmNewConversation> {
    let prefs = crate::pm_registry::pm_prefs_path_for_repo_path(&super::home_root());
    crate::pm_registry::load_pm_prefs(&prefs).map_or_else(
        |error| {
            tracing::warn!(%error, "when the overall PM began anew could not be read");
            Vec::new()
        },
        crate::pm_registry::PmPrefs::conversation_breaks,
    )
}

/// The overall PM's own repository, where the questions it asks wait (#9174).
/// It is no project, so the open projects do not name it.
fn own_questions() -> Option<Project> {
    let root = super::home_root();
    gwt_core::decision_queue::queue_path(&root)
        .exists()
        .then(|| Project {
            key: super::project_key(&root),
            name: "Overall PM".into(),
            root,
            pm_running: false,
        })
}

type RecordPage = (Vec<Entry>, Option<String>, usize, Option<String>);

/// The recorded messages of one page, where the page before it starts, how
/// many lines were lost, and the time this page ends at.
fn page(projects: &[Project], before: Option<&str>) -> io::Result<RecordPage> {
    let conversation = record::conversation()?;
    let page = conversation::read_page(before, PAGE)?;
    let target = |message: &Message, key: &String, theme: Option<u64>| {
        let project = projects.iter().find(|project| project.key == *key);
        let due = (message.id.clone(), Some(key.clone()));
        let (state, reason) = match project {
            _ if !conversation.undelivered.contains(&due) => (TargetState::Delivered, None),
            None => (TargetState::Unavailable, Some("The project is not open.")),
            Some(project) if !project.pm_running => (
                TargetState::Queued,
                Some("This project's PM is not running."),
            ),
            Some(_) => (TargetState::Queued, None),
        };
        Target {
            project_key: key.clone(),
            name: project.map_or_else(String::new, |project| project.name.clone()),
            theme: theme.map(|theme| format!("#{theme}")),
            state,
            reason,
        }
    };
    let until = before
        .and_then(|id| conversation.message(id))
        .map(|message| message.at.clone());
    let entries = page
        .messages
        .iter()
        .map(|message| Entry {
            id: message.id.clone(),
            at: message.at.clone(),
            author: message.author,
            text: message.text.clone(),
            text_tree: (message.author == Author::Pm).then(|| markdown_to_tree(&message.text)),
            cancelled: message.cancelled,
            attachments: message
                .files
                .iter()
                .map(|name| Attachment { name: name.clone() })
                .collect(),
            // A reply stands where the messages it answers stand now.
            sent_to: std::iter::once(message)
                .chain(
                    message
                        .answers
                        .iter()
                        .filter(|_| message.sources.is_empty())
                        .filter_map(|id| conversation.message(id)),
                )
                .flat_map(|message| {
                    let sent = message.sent_to.iter();
                    sent.map(|sent| target(message, &sent.project, sent.theme))
                })
                .collect(),
            candidates: message
                .candidates
                .iter()
                .map(|key| target(message, key, None))
                .collect(),
            // One summary can come from several answers; the first is enough
            // to get to the conversation it is about.
            source: message
                .sources
                .iter()
                .find_map(|id| conversation.outcome(id))
                .map(|outcome| Source {
                    project_key: outcome.project.clone(),
                    message_id: None,
                }),
            decision: None,
        })
        .collect();
    Ok((entries, page.before, page.unreadable, until))
}
