//! How the Project Manager of a project did in the last days, counted from the
//! records (SPEC pm/pm-evaluation-and-audit FR-001 to FR-006).
//!
//! Nothing is judged here: no score, no order, no model. What the records do
//! not say is named beside the numbers instead of being guessed.

use std::io;
use std::path::Path;

use gwt_core::decision_queue::{self as queue, AnsweredBy, DecisionItem, DecisionStatus};
use gwt_core::timestamp::UtcTimestamp;
use serde::Serialize;

use crate::pm_conversation::{
    PmConversationAvailability, PmConversationMessage, PmConversationRole,
};
use crate::work_results::levels::{level_fit, LevelFit};

pub const DAYS: i64 = 7;

/// What stays uncounted, in words for whoever reads the numbers.
pub const NOT_COUNTED: [&str; 5] = [
    "What you changed by saying so in the conversation",
    "Questions that need not have been asked, unless you marked them",
    "Waiting time does not leave out the time the Project Manager was stopped",
    "Whether a task started at a higher level than it needed",
    "Replies in earlier conversations of the Project Manager",
];

/// Times of the same kind. Few of them say little, so `count` is always read
/// with them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Times {
    pub count: usize,
    /// `None` without a single one, never 0.
    pub median_seconds: Option<u64>,
    pub longest_seconds: Option<u64>,
}

impl Times {
    fn of(mut seconds: Vec<u64>) -> Self {
        seconds.sort_unstable();
        Self {
            count: seconds.len(),
            median_seconds: seconds.get(seconds.len() / 2).copied(),
            longest_seconds: seconds.last().copied(),
        }
    }
}

/// What the user decided otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Overruled {
    /// Changes the Project Manager made first and the user had undone.
    pub undone: usize,
    pub kept: usize,
    /// Questions it withdrew and the user decided after all.
    pub taken_up_again: usize,
    /// Its own questions answered with another option than the one it
    /// recommended, out of those answered with one of the options.
    pub other_than_recommended: usize,
    pub recommendations: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Questions {
    /// Questions about the work that reached the user.
    pub asked: usize,
    pub answered: usize,
    /// Of the answers, those that took the recommended option.
    pub as_recommended: usize,
    /// Of the answers, those the user marked as not worth asking.
    pub needless: usize,
}

/// How long others waited for the Project Manager.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Waits {
    /// Questions it closes itself, until it did.
    pub answered: Times,
    /// The same questions that wait now.
    pub waiting: usize,
    pub longest_waiting_seconds: Option<u64>,
    /// Answers nobody has written into the Issue or the spec yet.
    pub not_written_down: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PmEvaluation {
    pub since: UtcTimestamp,
    pub until: UtcTimestamp,
    /// Unset, like every part below, when its record could not be read. Then
    /// `unread` says why.
    pub overruled: Option<Overruled>,
    pub questions: Option<Questions>,
    pub waits: Option<Waits>,
    pub levels: Option<LevelFit>,
    pub replies: Option<Times>,
    pub unread: Vec<String>,
    pub not_counted: [&'static str; 5],
}

/// Reads several stores, so call it off the GUI thread.
pub fn evaluate(project_root: &Path, until: UtcTimestamp) -> PmEvaluation {
    let since = until - time::Duration::days(DAYS);
    let mut unread = Vec::new();
    let items = queue::list(project_root, None, true)
        .map_err(|error| unread.push(format!("The questions could not be read: {error}")))
        .ok();
    let levels = level_fit(project_root, since, until)
        .map_err(|error| {
            unread.push(format!(
                "The results of the work could not be read: {error}"
            ))
        })
        .ok();
    let replies = conversation(project_root)
        .map_err(|error| unread.push(format!("The conversation could not be read: {error}")))
        .ok()
        .map(|messages| replies(&messages, since, until));
    let items = items.as_deref();
    PmEvaluation {
        since,
        until,
        overruled: items.map(|items| overruled(items, since, until)),
        questions: items.map(|items| questions(items, since, until)),
        waits: items.map(|items| waits(items, since, until)),
        levels,
        replies,
        unread,
        not_counted: NOT_COUNTED,
    }
}

/// The session of the Project Manager that is registered now, if there is one.
pub(crate) fn registered_session(project_root: &Path) -> io::Result<Option<gwt_agent::Session>> {
    let prefs = crate::pm_registry::load_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(project_root),
    )?;
    let Some(registration) = prefs.registration else {
        return Ok(None);
    };
    gwt_agent::validate_session_id_path_component(&registration.session_id)
        .map_err(io::Error::other)?;
    gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", registration.session_id)),
    )
    .map(Some)
}

/// Its conversation; empty when there is none.
fn conversation(project_root: &Path) -> io::Result<Vec<PmConversationMessage>> {
    let Some(session) = registered_session(project_root)? else {
        return Ok(Vec::new());
    };
    let read = crate::pm_conversation::read_for_session(&session);
    match read.availability {
        PmConversationAvailability::Ready => Ok(read.messages),
        PmConversationAvailability::Waiting => Ok(Vec::new()),
        PmConversationAvailability::Unsupported | PmConversationAvailability::Unavailable => {
            Err(io::Error::other(read.detail.unwrap_or_else(|| {
                "gwt cannot read the conversations of this tool".into()
            })))
        }
    }
}

/// The user's answer to `item` in the time looked at, if it has one.
fn users_answer(item: &DecisionItem, since: UtcTimestamp, until: UtcTimestamp) -> bool {
    item.status == DecisionStatus::Answered
        && item.answer.as_ref().is_some_and(|answer| {
            answer.by == AnsweredBy::User && (since..=until).contains(&answer.answered_at)
        })
}

/// Whether the user took the recommended option. `None` when the answer is
/// none of the options, or none was recommended: words of the user's own are
/// not compared.
fn took_the_recommendation(item: &DecisionItem) -> Option<bool> {
    let recommended = item.recommendation.as_deref()?.trim();
    let is_option = |option: &String| option.trim() == recommended;
    item.options.iter().any(is_option).then_some(())?;
    Some(item.picked_option()?.trim() == recommended)
}

fn overruled(items: &[DecisionItem], since: UtcTimestamp, until: UtcTimestamp) -> Overruled {
    let mut found = Overruled::default();
    for item in items {
        found.taken_up_again += item
            .earlier
            .iter()
            .filter(|end| end.withdrawal.is_some() && (since..=until).contains(&end.reopened_at))
            .count();
        if !users_answer(item, since, until) {
            continue;
        }
        if item.is_pm_change() {
            let [keep, undo] = queue::PM_RATIFICATION_OPTIONS;
            let picked = item.picked_option();
            found.kept += usize::from(picked == Some(keep));
            found.undone += usize::from(picked == Some(undo));
        } else if item.is_the_pms_own() && item.asks_the_user_about_the_work() {
            if let Some(taken) = took_the_recommendation(item) {
                found.recommendations += 1;
                found.other_than_recommended += usize::from(!taken);
            }
        }
    }
    found
}

fn questions(items: &[DecisionItem], since: UtcTimestamp, until: UtcTimestamp) -> Questions {
    let mut found = Questions::default();
    for item in items
        .iter()
        .filter(|item| item.asks_the_user_about_the_work())
    {
        found.asked += usize::from((since..=until).contains(&item.created_at));
        if users_answer(item, since, until) {
            found.answered += 1;
            found.as_recommended += usize::from(took_the_recommendation(item) == Some(true));
            found.needless += usize::from(item.needless_at.is_some());
        }
    }
    found
}

fn waits(items: &[DecisionItem], since: UtcTimestamp, until: UtcTimestamp) -> Waits {
    let seconds = |from: UtcTimestamp, to: UtcTimestamp| {
        u64::try_from(to.signed_duration_since(from).whole_seconds()).ok()
    };
    let mut answered = Vec::new();
    let mut waiting = Vec::new();
    for item in items.iter().filter(|item| !item.kind.reaches_user()) {
        match (&item.answer, item.status) {
            (Some(answer), DecisionStatus::Answered)
                if answer.by == AnsweredBy::Pm && (since..=until).contains(&answer.answered_at) =>
            {
                answered.extend(seconds(item.created_at, answer.answered_at));
            }
            (_, DecisionStatus::Open) => waiting.extend(seconds(item.created_at, until)),
            _ => {}
        }
    }
    Waits {
        answered: Times::of(answered),
        waiting: waiting.len(),
        longest_waiting_seconds: waiting.into_iter().max(),
        not_written_down: items.iter().filter(|item| item.waits_for_record()).count(),
    }
}

/// From the user's words to the next words of the Project Manager. More words
/// before its reply belong to the same wait.
fn replies(messages: &[PmConversationMessage], since: UtcTimestamp, until: UtcTimestamp) -> Times {
    let mut asked: Option<UtcTimestamp> = None;
    let mut seconds = Vec::new();
    for message in messages {
        let Some(at) = message
            .timestamp
            .as_deref()
            .and_then(UtcTimestamp::parse_rfc3339)
        else {
            continue;
        };
        match message.role {
            PmConversationRole::User => {
                asked.get_or_insert(at);
            }
            PmConversationRole::Assistant => {
                let Some(asked) = asked.take() else {
                    continue;
                };
                if (since..=until).contains(&asked) {
                    seconds.extend(
                        u64::try_from(at.signed_duration_since(asked).whole_seconds()).ok(),
                    );
                }
            }
        }
    }
    Times::of(seconds)
}

#[cfg(test)]
mod tests;
