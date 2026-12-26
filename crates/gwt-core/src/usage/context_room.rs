//! How much of its room a conversation has used.
//!
//! The room ends where the CLI shortens the conversation by itself, not at the
//! model's own limit. Only the end of the transcript is read, so this costs
//! the same for a short and a long conversation.

use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use super::{claude::parse_claude_transcript, codex::parse_codex_session, model_context};

/// How much of the end of a transcript is read. One line can hold a whole tool
/// result.
const TAIL_BYTES: u64 = 1024 * 1024;

/// Claude Code shortens a conversation about this many tokens before its
/// auto-compact window is full: near 367K of 400K, and near 967K of 1M.
const CLAUDE_KEEPS_FREE: u64 = 33_000;

/// The auto-compact window of the models with a native 1M window.
const CLAUDE_NATIVE_1M_WINDOW: u64 = 400_000;

/// The settings of Claude Code that change where it shortens a conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeWindow {
    /// `CLAUDE_CODE_AUTO_COMPACT_WINDOW`.
    pub auto_compact: Option<String>,
    /// `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE`: shorten it at this part of the window.
    pub percent: Option<String>,
    /// `CLAUDE_CODE_DISABLE_1M_CONTEXT=1`.
    pub without_1m: bool,
}

impl ClaudeWindow {
    fn room(&self, model: &str, asked_for_1m: bool, used: u64) -> Option<u64> {
        let native = model_context::has_native_1m(model);
        let limit = if self.without_1m {
            200_000
        } else if asked_for_1m {
            1_000_000
        } else {
            model_context::context_limit(model)?
        };
        let percent = self
            .percent
            .as_deref()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|percent| (1..=100).contains(percent));
        let set = self.auto_compact.as_deref().and_then(tokens);
        let window = match set {
            Some(set) => set.max(100_000),
            // With a percentage, Claude Code counts it from the whole 1M.
            None if native && percent.is_none() => CLAUDE_NATIVE_1M_WINDOW,
            None => limit,
        }
        .min(limit);
        // A person can give one conversation a larger window, which no file
        // says. A conversation that is already past the usual end has one.
        let usual = window.saturating_sub(CLAUDE_KEEPS_FREE);
        [
            percent.map_or(usual, |percent| usual.min(window * percent / 100)),
            limit.saturating_sub(CLAUDE_KEEPS_FREE),
        ]
        .into_iter()
        .find(|room| used <= *room)
    }
}

/// `200000`, `200k` or `1M`.
fn tokens(value: &str) -> Option<u64> {
    let value = value.trim().to_ascii_lowercase();
    let (number, unit) = match value.strip_suffix(['k', 'm']) {
        Some(number) if value.ends_with('k') => (number, 1_000),
        Some(number) => (number, 1_000_000),
        None => (value.as_str(), 1),
    };
    number.parse::<u64>().ok()?.checked_mul(unit)
}

/// How much of its room the Claude Code conversation in `transcript` has used,
/// in percent. `None` when that cannot be told.
pub fn claude_used_pct(
    transcript: &Path,
    requested_model: Option<&str>,
    window: &ClaudeWindow,
) -> Option<u8> {
    let tail = since_it_was_shortened(&tail(transcript)?);
    // A subagent has a conversation of its own.
    let own = tail
        .lines()
        .filter(|line| !line.contains("\"isSidechain\":true"))
        .collect::<Vec<_>>()
        .join("\n");
    let usage = parse_claude_transcript("", &own);
    let used = usage.context_used_tokens?;
    let asked_for_1m = requested_model.is_some_and(|model| model.contains("[1m]"));
    percent(
        used,
        window.room(usage.model.as_deref()?, asked_for_1m, used)?,
    )
}

/// How much of its room the Codex conversation in `rollout` has used, in
/// percent. Codex writes the window down itself.
pub fn codex_used_pct(rollout: &Path) -> Option<u8> {
    let usage = parse_codex_session("", &since_it_was_shortened(&tail(rollout)?));
    percent(usage.context_used_tokens?, usage.context_limit_tokens?)
}

fn percent(used: u64, room: u64) -> Option<u8> {
    (room > 0).then(|| (used.saturating_mul(100) / room).min(100) as u8)
}

fn tail(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // The first line is cut off unless the whole file was read.
    Some(match text.split_once('\n') {
        Some((_, rest)) if start > 0 => rest.to_string(),
        _ => text.into_owned(),
    })
}

/// What was written after the CLI last shortened the conversation. The counts
/// before that say nothing about what it holds now.
fn since_it_was_shortened(tail: &str) -> String {
    let lines: Vec<_> = tail.lines().collect();
    let mark = lines.iter().rposition(|line| {
        [
            "\"subtype\":\"compact_boundary\"",
            "\"type\":\"compacted\"",
            "\"type\":\"context_compacted\"",
        ]
        .iter()
        .any(|mark| line.contains(mark))
    });
    lines[mark.map_or(0, |mark| mark + 1)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(model: &str, tokens: u64) -> String {
        serde_json::json!({
            "type": "assistant",
            "message": { "model": model, "usage": {
                "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": tokens - 10,
            }},
        })
        .to_string()
    }

    fn used(lines: &[String], requested: Option<&str>, window: &ClaudeWindow) -> Option<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.jsonl");
        std::fs::write(&path, lines.join("\n")).unwrap();
        claude_used_pct(&path, requested, window)
    }

    #[test]
    fn the_room_ends_where_claude_code_shortens_the_conversation() {
        let auto = ClaudeWindow::default();
        for (model, requested, tokens, expected) in [
            ("claude-opus-5-6", None, 367_000, Some(100)),
            ("claude-opus-5-6", None, 183_500, Some(50)),
            // Past the usual end, so its window was made larger.
            ("claude-opus-5-6", None, 483_500, Some(50)),
            ("claude-opus-4-6", None, 83_500, Some(50)),
            ("claude-opus-4-6", Some("opus[1m]"), 483_500, Some(50)),
            ("claude-opus-4-6", None, 190_000, None),
            ("someone-elses-model", None, 1_000, None),
        ] {
            assert_eq!(
                used(&[answer(model, tokens)], requested, &auto),
                expected,
                "{model} {tokens}"
            );
        }
        for (set, percent, without_1m, tokens) in [
            ("200k", "", false, 83_500),
            ("1M", "", false, 483_500),
            ("", "", true, 83_500),
            ("", "80", false, 400_000),
            ("200k", "50", false, 50_000),
            ("200k", "99", false, 83_500),
        ] {
            let given = |value: &str| Some(value.to_string()).filter(|value| !value.is_empty());
            let window = ClaudeWindow {
                auto_compact: given(set),
                percent: given(percent),
                without_1m,
            };
            assert_eq!(
                used(&[answer("claude-sonnet-5", tokens)], None, &window),
                Some(50),
                "{set} {percent} {without_1m}"
            );
        }
    }

    #[test]
    fn a_shortened_conversation_and_a_subagent_do_not_count() {
        let auto = ClaudeWindow::default();
        let full = answer("claude-opus-5-6", 360_000);
        let shortened = r#"{"type":"system","subtype":"compact_boundary"}"#.to_string();
        assert_eq!(used(&[full.clone(), shortened.clone()], None, &auto), None);
        assert_eq!(
            used(
                &[full.clone(), shortened, answer("claude-opus-5-6", 36_700)],
                None,
                &auto
            ),
            Some(10)
        );
        let subagent = full.replacen('{', "{\"isSidechain\":true,", 1);
        assert_eq!(
            used(&[answer("claude-opus-5-6", 36_700), subagent], None, &auto),
            Some(10)
        );
    }

    #[test]
    fn only_the_end_of_a_long_transcript_is_read() {
        let mut lines = vec!["x".repeat(TAIL_BYTES as usize)];
        lines.push(answer("claude-opus-5-6", 36_700));
        assert_eq!(used(&lines, None, &ClaudeWindow::default()), Some(10));
    }

    #[test]
    fn codex_names_its_own_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let count = serde_json::json!({ "type": "event_msg", "payload": {
            "type": "token_count", "info": {
                "total_token_usage": { "input_tokens": 900_000, "output_tokens": 10 },
                "last_token_usage": { "input_tokens": 129_200, "cached_input_tokens": 100_000 },
                "model_context_window": 258_400,
        }}});
        std::fs::write(&path, count.to_string()).unwrap();
        assert_eq!(codex_used_pct(&path), Some(50));
        std::fs::write(&path, format!("{count}\n{{\"type\":\"compacted\"}}")).unwrap();
        assert_eq!(codex_used_pct(&path), None);
        assert_eq!(codex_used_pct(&dir.path().join("none.jsonl")), None);
    }
}
