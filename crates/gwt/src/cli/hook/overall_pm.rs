//! Hooks of the overall PM and of the projects' PMs while it is in use
//! (#8152). They keep which owner message a turn answers and carry the answer
//! back; with the switch off they do nothing.

use std::{io, path::Path};

use gwt_core::{
    deadline_budget::DeadlineBudget,
    operation_deadline::{self, ScopedOperationDeadline},
    timestamp::UtcTimestamp,
};
use serde_json::Value;

use super::{pm_reporting::registered_pm_session, IntentBoundaryEvent};
use crate::{
    overall_pm::{self, conversation, Role},
    pm_conversation::{PmConversationMessage, PmConversationRole},
};

/// How long the start of a turn may wait for the record. The other steps of the
/// hook share a much shorter time, and on a busy machine they leave none. A turn
/// that is not noted down answers no message, and the owner waits for nothing.
const TURN_RECORD_BUDGET: DeadlineBudget =
    DeadlineBudget::new("PM_TURN_RECORD", std::time::Duration::from_secs(5));

/// Time of its own for a step that must not be left out at the start of a turn.
pub(super) fn own_time(event: IntentBoundaryEvent) -> Option<ScopedOperationDeadline> {
    (event == IntentBoundaryEvent::UserPromptSubmit).then(|| {
        ScopedOperationDeadline::enter_own(operation_deadline::now() + TURN_RECORD_BUDGET.resolve())
    })
}

/// The caller's session and which PM it is.
fn pm_of(worktree: &Path, session: Option<&str>) -> io::Result<Option<(String, Role)>> {
    let Some(role) = overall_pm::role(worktree)? else {
        return Ok(None);
    };
    Ok(registered_pm_session(worktree, session).map(|session| (session, role)))
}

/// What a PM needs beside the prompt it just got, or after its provider
/// started or shortened the conversation.
pub(super) fn context(
    event: IntentBoundaryEvent,
    input: &str,
    worktree: &Path,
    session: Option<&str>,
) -> Option<String> {
    let _own_time = own_time(event);
    let read = || -> io::Result<Option<String>> {
        let Some((session, role)) = pm_of(worktree, session)? else {
            return Ok(None);
        };
        match event {
            IntentBoundaryEvent::SessionStart => {
                conversation::resume_context(&role, &session).map(Some)
            }
            IntentBoundaryEvent::UserPromptSubmit => {
                let input: Value = serde_json::from_str(input).unwrap_or_default();
                match input.get("prompt").and_then(Value::as_str) {
                    Some(prompt) => conversation::begin_turn(&role, &session, prompt),
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        }
    };
    read().unwrap_or_else(|error| {
        tracing::warn!(%error, "the PM conversation record could not be used");
        Some(format!(
            "The PM conversation record could not be used: {error}. What came from Home or from \
             another PM may be missing here."
        ))
    })
}

/// What a PM in the middle of a turn has to know about who waits for it.
pub(super) fn waiting_notice(worktree: &Path, session: Option<&str>) -> Option<String> {
    let read = || -> io::Result<Option<String>> {
        match pm_of(worktree, session)? {
            Some((_, role)) => conversation::keeps_waiting(&role, UtcTimestamp::now()),
            None => Ok(None),
        }
    };
    read().unwrap_or_else(|error| {
        tracing::warn!(%error, "what waits for the PM could not be read");
        None
    })
}

/// Carry the answer of a finished turn to Home or to the overall PM.
pub(super) fn handle_stop(input: &str, worktree: &Path, session: Option<&str>) {
    let carry = || -> io::Result<()> {
        let Some((session, role)) = pm_of(worktree, session)? else {
            return Ok(());
        };
        let input: Value = serde_json::from_str(input).unwrap_or_default();
        let answer = match input.get("last_assistant_message").and_then(Value::as_str) {
            Some(answer) => answer.to_owned(),
            // Home shows what ended the turn, and no word said on the way
            // (pm-conversation-home FR-073).
            None if role == Role::Overall => answer_of_the_turn(&session)?,
            None => last_answer(&session)?,
        };
        conversation::end_turn(&role, &session, &answer, |text, handed| {
            is_in_conversation(&session, text, handed)
        })
    };
    if let Err(error) = carry() {
        tracing::warn!(%error, "a PM's answer was not carried on");
    }
}

/// Whether the provider took `text` into the conversation after it was handed
/// to the pane, by its own transcript.
fn is_in_conversation(session: &str, text: &str, handed: UtcTimestamp) -> bool {
    transcript(session).is_ok_and(|messages| {
        messages
            .iter()
            .rev()
            .take_while(|message| {
                message
                    .timestamp
                    .as_deref()
                    .and_then(UtcTimestamp::parse_rfc3339)
                    .is_none_or(|at| at >= handed)
            })
            .any(|message| {
                message.role == PmConversationRole::User
                    && message.timestamp.is_some()
                    && conversation::same_words(&message.text, text)
            })
    })
}

fn transcript(session: &str) -> io::Result<Vec<PmConversationMessage>> {
    gwt_agent::validate_session_id_path_component(session).map_err(io::Error::other)?;
    let session = gwt_agent::Session::load_and_migrate(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session}.toml")),
    )
    .map_err(io::Error::other)?;
    Ok(crate::pm_conversation::read_for_session(&session).messages)
}

/// What ended the newest turn in the provider's own transcript. Empty when it
/// ended without an answer, also when the PM said something on the way.
fn answer_of_the_turn(session: &str) -> io::Result<String> {
    gwt_agent::validate_session_id_path_component(session).map_err(io::Error::other)?;
    let session = gwt_agent::Session::load_and_migrate(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session}.toml")),
    )
    .map_err(io::Error::other)?;
    let mut reader = crate::pm_conversation::PmConversationReader::default();
    Ok(reader
        .read_answer_of_the_turn(&session)
        .unwrap_or_default())
}

/// The newest answer in the provider's own transcript, for providers that do
/// not hand it to the hook. Empty when the turn ended without one.
fn last_answer(session: &str) -> io::Result<String> {
    Ok(transcript(session)?
        .into_iter()
        .rev()
        .take_while(|message| message.role == PmConversationRole::Assistant)
        .next()
        .map(|message| message.text)
        .unwrap_or_default())
}
