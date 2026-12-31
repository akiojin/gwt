//! gwt's own record of a PM conversation, for tools whose store has no format
//! that gwt reads. The hooks write the user's words and the answer of each turn.

use std::io::Write;
use std::path::{Path, PathBuf};

use gwt_agent::{AgentId, Session};
use gwt_core::timestamp::UtcTimestamp;
use gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE;
use serde::{Deserialize, Serialize};

use super::{PmConversationMessage, PmConversationRole};

/// Longer text is cut, so that one turn never makes the record unreadable.
const MAX_TURN_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Turn {
    conversation: String,
    id: String,
    role: PmConversationRole,
    text: String,
    at: UtcTimestamp,
}

pub(super) fn is_recorded(agent: &AgentId) -> bool {
    matches!(
        agent,
        AgentId::OpenCode | AgentId::OpenClaw | AgentId::Hermes
    )
}

/// The records stand beside the PM's worktree; no other worktree has any.
pub(super) fn directory(worktree: &Path) -> Option<PathBuf> {
    crate::pm_registry::is_canonical_pm_worktree(worktree)
        .then(|| worktree.parent().map(|pm| pm.join("conversations")))
        .flatten()
}

pub(super) fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn file(directory: &Path, conversation: &str) -> PathBuf {
    directory.join(format!("{conversation}.jsonl"))
}

/// Keep one side of a turn. `session` is gwt's id, `conversation` the tool's.
pub(crate) fn keep(
    session: &str,
    conversation: &str,
    role: PmConversationRole,
    text: &str,
) -> std::io::Result<()> {
    if gwt_agent::validate_session_id_path_component(session).is_err()
        || !is_plain_id(conversation)
        || text.trim().is_empty()
    {
        return Ok(());
    }
    let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session}.toml"));
    let Ok(session) = Session::load(&path) else {
        return Ok(());
    };
    let Some(directory) =
        directory(&session.worktree_path).filter(|_| is_recorded(&session.agent_id))
    else {
        return Ok(());
    };
    std::fs::create_dir_all(&directory)?;
    append(&file(&directory, conversation), conversation, role, text)
}

pub(super) fn append(
    path: &Path,
    conversation: &str,
    role: PmConversationRole,
    text: &str,
) -> std::io::Result<()> {
    let mut end = text.len().min(MAX_TURN_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    let earlier = match std::fs::read(path) {
        Ok(earlier) => earlier,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    // A tool can report the end of one turn more than once.
    let repeated = earlier
        .split(|byte| *byte == b'\n')
        .rfind(|line| !line.is_empty())
        .and_then(|line| serde_json::from_slice::<Turn>(line).ok())
        .is_some_and(|last| last.role == role && last.text == text);
    if repeated {
        return Ok(());
    }
    let mut line = Vec::new();
    serde_json::to_writer(
        &mut line,
        &Turn {
            conversation: conversation.to_owned(),
            id: uuid::Uuid::new_v4().to_string(),
            role,
            text: text.to_owned(),
            at: UtcTimestamp::now(),
        },
    )?;
    line.push(b'\n');
    // What a write that was cut short left behind would make the whole record
    // unreadable.
    let complete = earlier
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    if complete < earlier.len() {
        // Windows refuses to shorten a file through an append-only handle.
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_len(complete as u64)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(&line)
}

pub(super) fn message(
    value: &serde_json::Value,
    id: &str,
) -> Result<Option<PmConversationMessage>, &'static str> {
    let turn: Turn = serde_json::from_value(value.clone())
        .map_err(|_| "The conversation store contains an unsupported record.")?;
    if turn.conversation != id {
        return Err("Conversation identity does not match this PM session.");
    }
    if turn.role == PmConversationRole::Assistant && turn.text.trim() == REPORTS_ONLY_RESPONSE {
        return Ok(None);
    }
    Ok(Some(PmConversationMessage {
        id: turn.id,
        role: turn.role,
        text: turn.text,
        timestamp: value["at"].as_str().map(str::to_owned),
        source_key: None,
        author: None,
    }))
}
