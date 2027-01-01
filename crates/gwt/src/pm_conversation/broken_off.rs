//! Whether a person broke off the last turn of an agent (Esc). No hook tells
//! it, so the window still says that the agent works; the tool's own record of
//! the conversation says it.
use std::io::{Read, Seek, SeekFrom};

use gwt_agent::{AgentId, Session};
use gwt_core::timestamp::UtcTimestamp;
use serde_json::Value;

/// The mark is one of the last records.
const TAIL_BYTES: u64 = 256 * 1024;
/// A tool that is ended by gwt may write the same mark on its way out.
const WITH_THE_END: time::Duration = time::Duration::seconds(2);

pub(crate) fn last_turn_was_broken_off(session: &Session) -> bool {
    let path = super::ConversationKey::from_session(session, true)
        .ok()
        .and_then(|key| key.locate());
    let Some(records) = path.and_then(|path| tail(&path).ok()) else {
        return false;
    };
    broken_off_at(&session.agent_id, &records)
        .is_some_and(|at| at.is_none_or(|at| at + WITH_THE_END < session.updated_at))
}

/// The same for a session that goes on, by its record.
pub(super) fn in_record(path: &std::path::Path, agent: &AgentId) -> bool {
    tail(path).is_ok_and(|records| broken_off_at(agent, &records).is_some())
}

fn tail(path: &std::path::Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let from = file.metadata()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// When it was broken off, if that is the last thing that happened.
fn broken_off_at(agent: &AgentId, records: &str) -> Option<Option<UtcTimestamp>> {
    for line in records.lines().rev() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(broken_off) = broke_off(agent, &record) {
            let at = record["timestamp"].as_str();
            return broken_off.then(|| at.and_then(UtcTimestamp::parse_rfc3339));
        }
    }
    None
}

/// Whether a person broke the turn off with this record. `None`: the record is
/// no part of a turn.
pub(super) fn broke_off(agent: &AgentId, record: &Value) -> Option<bool> {
    match agent {
        AgentId::ClaudeCode => claude(record),
        AgentId::Codex => codex(record),
        _ => None,
    }
}

fn claude(record: &Value) -> Option<bool> {
    match record["type"].as_str()? {
        "assistant" => Some(false),
        "user" => {
            const MARK: &str = "[Request interrupted by user";
            let content = &record["message"]["content"];
            let marked = |text: &Value| text.as_str().is_some_and(|text| text.starts_with(MARK));
            let block = |block: &Value| marked(&block["text"]);
            Some(marked(content) || content.as_array().is_some_and(|all| all.iter().any(block)))
        }
        _ => None,
    }
}

fn codex(record: &Value) -> Option<bool> {
    let payload = &record["payload"];
    match (record["type"].as_str()?, payload["type"].as_str()) {
        ("event_msg", Some("turn_aborted")) => Some(payload["reason"] == "interrupted"),
        ("event_msg", Some("token_count")) => None,
        // It tells the model the same, before or after the event.
        ("response_item", Some("message")) if payload["role"] == "user" => {
            let told = payload["content"].to_string().contains("<turn_aborted>");
            (!told).then_some(false)
        }
        ("event_msg" | "response_item", _) => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(agent: &AgentId, records: &[Value]) -> Option<Option<UtcTimestamp>> {
        let lines = records.iter().map(Value::to_string).collect::<Vec<_>>();
        broken_off_at(agent, &lines.join("\n"))
    }

    #[test]
    fn only_a_mark_at_the_end_means_that_the_turn_was_broken_off() {
        let time = "2026-12-27T05:00:00Z";
        let when = Some(UtcTimestamp::parse_rfc3339(time));
        let said = |role: &str, text: &str| {
            serde_json::json!({"type": role, "timestamp": time,
                "message": {"content": [{"type": "text", "text": text}]}})
        };
        let mark = said("user", "[Request interrupted by user for tool use]");
        let other = serde_json::json!({"type": "file-history-snapshot"});
        let claude = AgentId::ClaudeCode;
        assert_eq!(at(&claude, &[mark.clone(), other]), when);
        assert_eq!(at(&claude, &[mark.clone(), said("user", "go on")]), None);
        assert_eq!(at(&claude, &[mark, said("assistant", "I go on")]), None);
        assert_eq!(at(&claude, &[]), None);

        let event = |payload: Value| serde_json::json!({"type": "event_msg", "timestamp": time, "payload": payload});
        let aborted =
            |reason: &str| event(serde_json::json!({"type": "turn_aborted", "reason": reason}));
        let count = event(serde_json::json!({"type": "token_count"}));
        let begun = event(serde_json::json!({"type": "task_started"}));
        let codex = AgentId::Codex;
        assert_eq!(at(&codex, &[aborted("interrupted"), count]), when);
        assert_eq!(at(&codex, &[aborted("interrupted"), begun]), None);
        assert_eq!(at(&codex, &[aborted("replaced")]), None);
    }
}
