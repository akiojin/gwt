use super::{same_path, PmConversationMessage, PmConversationRole};
use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{detect_provider_limit_notice, TurnFailure, UsageProvider};
use serde_json::Value;
use std::path::Path;

pub(super) fn message(
    value: &Value,
    id: &str,
    cwd: &Path,
) -> Result<Option<PmConversationMessage>, &'static str> {
    let kind = value["type"].as_str();
    if kind == Some("attachment") {
        return queued_owner_message(value, id, cwd);
    }
    if !matches!(kind, Some("user" | "assistant")) {
        return Ok(None);
    }
    if value["isSidechain"].as_bool() == Some(true) {
        return Ok(None);
    }
    if value["isMeta"].as_bool() == Some(true)
        || value["isCompactSummary"].as_bool() == Some(true)
        || value["promptSource"].as_str() == Some("system")
        || value["origin"]["kind"]
            .as_str()
            .is_some_and(|kind| kind != "human")
    {
        return Ok(None);
    }
    verify_identity(value, id, cwd)?;
    let message = &value["message"];
    if message["role"].as_str() != kind {
        return Ok(None);
    }
    let role = if kind == Some("user") {
        PmConversationRole::User
    } else {
        PmConversationRole::Assistant
    };
    let text = match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return Ok(None),
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    if value["isApiErrorMessage"].as_bool() == Some(true) && tells_a_limit(value, &text) {
        return Ok(None);
    }
    let uuid = value["uuid"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Conversation message identity is missing.")?;
    // UUID identifies a transcript record. Message IDs are shared by thinking,
    // tool, and text blocks and cannot be used to discard a whole message.
    Ok(Some(PmConversationMessage {
        id: uuid.to_owned(),
        role,
        text,
        timestamp: value["timestamp"].as_str().map(str::to_owned),
        source_key: None,
        author: None,
    }))
}

/// Whether something was given to the PM here: the words of a person, of gwt
/// or of the tool. What the PM says next is of a new turn. What a tool answers
/// is of the same turn, as in the record of Codex.
pub(super) fn is_input(value: &Value) -> bool {
    // What waited while the PM worked is written as a command of its own.
    let waited = value["type"] == "attachment" && value["attachment"]["type"] == "queued_command";
    let answers_a_tool = (value["message"]["content"].as_array()).is_some_and(|blocks| {
        !blocks.is_empty() && blocks.iter().all(|block| block["type"] == "tool_result")
    });
    (value["type"] == "user" && !answers_a_tool || waited)
        && value["isSidechain"].as_bool() != Some(true)
}

/// Whether the PM goes on working after these words: they came with a call of a
/// tool. What Claude Code itself says of a failure is never that.
pub(super) fn goes_on(value: &Value) -> bool {
    value["message"]["stop_reason"] == "tool_use" && !is_failure(value)
}

/// Whether Claude Code itself says here that the turn failed.
pub(super) fn is_failure(value: &Value) -> bool {
    value["isApiErrorMessage"] == true
}

/// Claude Code writes its refusal at a usage limit as an answer. The PM did not
/// say it, and gwt shows the limit and its end by itself. Only what gwt reads as
/// a limit counts: the reason of any other refusal stands nowhere else.
fn tells_a_limit(value: &Value, text: &str) -> bool {
    let cause = value["error"].as_str().unwrap_or_default();
    let said_at = value["timestamp"].as_str();
    let said_at = said_at.and_then(UtcTimestamp::parse_rfc3339);
    TurnFailure::new(cause, Some(text))
        .plan_limit
        .and_then(|words| {
            detect_provider_limit_notice(&words, said_at.unwrap_or_else(UtcTimestamp::now))
        })
        .is_some_and(|notice| notice.provider == Some(UsageProvider::ClaudeCode))
}

fn verify_identity(value: &Value, id: &str, cwd: &Path) -> Result<(), &'static str> {
    if value["sessionId"].as_str() != Some(id)
        || !value["cwd"]
            .as_str()
            .is_some_and(|path| same_path(Path::new(path), cwd))
    {
        return Err("Conversation identity does not match this PM session.");
    }
    Ok(())
}

/// Issue #8086: a message the owner submits while the PM is mid-turn is
/// absorbed into that turn and recorded only as a human-turn
/// `queued_command` attachment, never as a `user` record. Generated queued
/// commands (task notifications, scheduled wakes) carry no human turn.
fn queued_owner_message(
    value: &Value,
    id: &str,
    cwd: &Path,
) -> Result<Option<PmConversationMessage>, &'static str> {
    let attachment = &value["attachment"];
    if attachment["type"] != "queued_command"
        || attachment["humanTurn"].as_bool() != Some(true)
        || attachment["origin"]["kind"].as_str() != Some("human")
        || attachment["commandMode"]
            .as_str()
            .is_some_and(|mode| mode != "prompt")
        || value["isSidechain"].as_bool() == Some(true)
    {
        return Ok(None);
    }
    verify_identity(value, id, cwd)?;
    let Some(text) = attachment["prompt"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    else {
        return Ok(None);
    };
    let uuid = value["uuid"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Conversation message identity is missing.")?;
    Ok(Some(PmConversationMessage {
        id: uuid.to_owned(),
        role: PmConversationRole::User,
        text: text.to_owned(),
        timestamp: attachment["timestamp"]
            .as_str()
            .or_else(|| value["timestamp"].as_str())
            .map(str::to_owned),
        source_key: None,
        author: None,
    }))
}
