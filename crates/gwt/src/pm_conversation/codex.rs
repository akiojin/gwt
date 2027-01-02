use super::{gwt_tells_of_it, same_path, PmConversationMessage, PmConversationRole};
use gwt_core::usage::UsageProvider;
use serde_json::Value;
use std::path::Path;

pub(super) fn validate_identity(value: &Value, id: &str, cwd: &Path) -> Result<bool, &'static str> {
    if value["type"] != "session_meta" {
        return Ok(false);
    }
    let meta = &value["payload"];
    if meta["id"].as_str() != Some(id)
        || !meta["cwd"]
            .as_str()
            .is_some_and(|path| same_path(Path::new(path), cwd))
    {
        return Err("Conversation identity does not match this PM session.");
    }
    Ok(true)
}

/// How the blocks begin and end in which Codex tells the model about the place
/// and its instructions. It sends them in a person's name.
const CONTEXT: [(&str, &str); 7] = [
    ("<environment_context>", "</environment_context>"),
    ("<user_instructions>", "</user_instructions>"),
    ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
    ("<permissions instructions>", "</permissions instructions>"),
    ("<skill>", "</skill>"),
    ("<turn_aborted>", "</turn_aborted>"),
    // What a hook tells the model to go on with after its turn.
    ("<hook_prompt ", "</hook_prompt>"),
];

/// Whether a block is one that Codex wrote. A person's own words that only
/// name such a block stay theirs.
pub(super) fn is_context(text: &str) -> bool {
    let text = text.trim();
    CONTEXT
        .iter()
        .any(|(start, end)| text.starts_with(start) && text.ends_with(end))
}

/// Whether something was given to the PM here: the words of a person, of gwt
/// or of the tool. What the PM says next is of a new piece of its work.
pub(super) fn is_input(value: &Value) -> bool {
    let payload = &value["payload"];
    value["type"] == "response_item" && payload["type"] == "message" && payload["role"] == "user"
}

/// Whether the PM goes on working after these words.
pub(super) fn goes_on(value: &Value) -> bool {
    let payload = &value["payload"];
    payload["phase"] == "commentary" || payload["channel"] == "commentary"
}

/// What Codex says of a turn that an error ended. No answer comes then, and it
/// stands only in the record that ends the turn.
pub(super) fn failure(value: &Value) -> Option<PmConversationMessage> {
    let payload = &value["payload"];
    if value["type"] != "event_msg" || payload["type"] != "task_complete" {
        return None;
    }
    let why = payload["error"]["message"].as_str()?.trim();
    let turn = payload["turn_id"].as_str().or(value["timestamp"].as_str());
    (!why.is_empty()).then(|| PmConversationMessage {
        id: format!("failed-{}", turn.unwrap_or_default()),
        role: PmConversationRole::Assistant,
        text: format!("Error: {why}"),
        timestamp: value["timestamp"].as_str().map(str::to_owned),
        source_key: None,
        author: None,
    })
}

/// Whether the [`failure`] is a refusal at a usage limit that gwt tells of.
pub(super) fn tells_a_limit(value: &Value) -> bool {
    let why = value["payload"]["error"]["message"].as_str();
    // The screen shows it behind this sign, and gwt reads it there.
    why.is_some_and(|why| {
        gwt_tells_of_it(&format!("■ {}", why.trim()), value, UsageProvider::Codex)
    })
}

pub(super) fn message(value: &Value) -> Result<Option<PmConversationMessage>, &'static str> {
    let payload = &value["payload"];
    if value["type"] != "response_item" || payload["type"] != "message" {
        return Ok(None);
    }
    if [value, payload].iter().any(|record| {
        record["origin"]["kind"]
            .as_str()
            .is_some_and(|kind| kind != "human")
    }) {
        return Ok(None);
    }
    let (role, block_type) = match payload["role"].as_str() {
        Some("user") => (PmConversationRole::User, "input_text"),
        Some("assistant") => (PmConversationRole::Assistant, "output_text"),
        _ => return Ok(None),
    };
    // The response item is authoritative; event_msg may repeat its content.
    // Analysis and reasoning are never part of the public conversation.
    if payload["phase"]
        .as_str()
        .is_some_and(|phase| !matches!(phase, "commentary" | "final" | "final_answer"))
        || payload["channel"]
            .as_str()
            .is_some_and(|channel| !matches!(channel, "commentary" | "final"))
    {
        return Ok(None);
    }
    let Some(blocks) = payload["content"].as_array() else {
        return Ok(None);
    };
    let text = blocks
        .iter()
        .filter(|block| block["type"] == block_type)
        .filter_map(|block| block["text"].as_str())
        .filter(|text| role != PmConversationRole::User || !is_context(text))
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        return Ok(None);
    }
    let id = payload["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Conversation message identity is missing.")?;
    Ok(Some(PmConversationMessage {
        id: id.to_owned(),
        role,
        text,
        timestamp: value["timestamp"].as_str().map(str::to_owned),
        source_key: None,
        author: None,
    }))
}
