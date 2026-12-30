//! Grok Build. Its `updates.jsonl` is the stream of Agent Client Protocol
//! `session/update` notifications that `grok --resume` starts again from.

use gwt_core::timestamp::UtcTimestamp;
use serde_json::Value;

use super::{
    claude_person_words, command_title, file_title, plain_fields, title_line, ConversationKey,
    Said, SessionStepKind, SessionStepState, StepNews,
};
use crate::pm_conversation::PmConversationRole;

fn update(record: &Value) -> &Value {
    &record["params"]["update"]
}

/// The envelope counts in seconds; the agent's own time is finer.
pub(super) fn time(record: &Value) -> Option<String> {
    let at = match record["params"]["_meta"]["agentTimestampMs"].as_i64() {
        Some(millis) => UtcTimestamp::from_timestamp(
            millis.div_euclid(1000),
            u32::try_from(millis.rem_euclid(1000)).ok()? * 1_000_000,
        ),
        None => record["timestamp"]
            .as_i64()
            .and_then(UtcTimestamp::from_unix_seconds),
    }?;
    Some(at.to_rfc3339_millis())
}

/// `locate` already matched the store's summary to the Session's worktree, so
/// a record that carries the conversation's id settles the identity.
pub(super) fn said(value: &Value, key: &ConversationKey, identity_seen: &mut bool) -> Vec<Said> {
    if value["params"]["sessionId"].as_str() != Some(&key.id) {
        return Vec::new();
    }
    *identity_seen = true;
    if value["method"] != "session/update" {
        return Vec::new();
    }
    let update = update(value);
    let chunk = |role: PmConversationRole| {
        let text = match update["content"]["type"].as_str() {
            Some("text") => update["content"]["text"].as_str().unwrap_or_default(),
            _ => return Vec::new(),
        };
        vec![Said::Chunk {
            id: update["messageId"].as_str().map(str::to_owned),
            text: if role == PmConversationRole::User {
                claude_person_words(text)
            } else {
                text.to_owned()
            },
            role,
        }]
    };
    match update["sessionUpdate"].as_str() {
        Some("user_message_chunk") => chunk(PmConversationRole::User),
        Some("agent_message_chunk") => chunk(PmConversationRole::Assistant),
        Some("agent_thought_chunk") => vec![Said::Pause],
        Some(news @ ("tool_call" | "tool_call_update")) => update["toolCallId"]
            .as_str()
            .map(|id| step(id, news == "tool_call", update, key))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn step(id: &str, starts: bool, update: &Value, key: &ConversationKey) -> Said {
    let input = &update["rawInput"];
    let own_title = update["title"].as_str().map(title_line);
    let kind = update["kind"].as_str().map(|kind| match kind {
        "execute" => SessionStepKind::Shell,
        "read" => SessionStepKind::Read,
        "edit" | "delete" | "move" => SessionStepKind::Edit,
        "search" => SessionStepKind::Search,
        "fetch" => SessionStepKind::Web,
        _ => SessionStepKind::Other,
    });
    // Its own title describes the step in words of its own; what the step
    // works on is the same for every tool.
    let title = command(input)
        .map(|command| command_title(&command, None))
        .or_else(|| {
            update["locations"][0]["path"]
                .as_str()
                .map(|path| file_title(path, key))
        })
        .or_else(|| {
            kind.is_some_and(|kind| kind != SessionStepKind::Other)
                .then(|| own_title.clone())
                .flatten()
        });
    Said::Step(StepNews {
        id: id.to_owned(),
        starts,
        kind,
        tool: own_title,
        title,
        state: match update["status"].as_str() {
            Some("completed") => Some(SessionStepState::Done),
            Some("failed") => Some(SessionStepState::Failed),
            _ => None,
        },
        has_input: !input.is_null(),
        has_output: !output_of(update).is_empty(),
    })
}

fn command(input: &Value) -> Option<String> {
    match &input["command"] {
        Value::String(command) => Some(command.clone()),
        Value::Array(words) => Some(
            words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

pub(super) fn input(record: &Value) -> String {
    let input = &update(record)["rawInput"];
    command(input).unwrap_or_else(|| plain_fields(input))
}

pub(super) fn output(record: &Value) -> String {
    output_of(update(record))
}

fn output_of(update: &Value) -> String {
    let shown = update["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|part| match part["type"].as_str() {
            Some("content") => part["content"]["text"]
                .as_str()
                .unwrap_or("[Not text]")
                .to_owned(),
            Some("diff") => format!(
                "{}\n{}",
                part["path"].as_str().unwrap_or_default(),
                part["newText"].as_str().unwrap_or_default()
            ),
            _ => "[Not text]".to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    if shown.is_empty() {
        plain_fields(&update["rawOutput"])
    } else {
        shown
    }
}
