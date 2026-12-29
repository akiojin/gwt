//! Entry-line formatting and self-target detection for `board-reminder`.
//!
//! These helpers turn a list of [`BoardEntry`] values into the text body
//! that gets injected via `additionalContext`. The `[for-you]`-equivalent
//! marker (FR-041 / FR-043) is sourced from [`super::texts::FOR_YOU_MARKER`]
//! so that the entry-line prefix and reminder body never share verbatim
//! substrings.

use gwt_core::coordination::{self, BoardEntry};

use super::texts::{
    user_prompt_reminder, FOR_YOU_MARKER, INJECTION_HEADER, NO_RECENT_POSTS_LINE,
    SESSION_START_HEADER,
};

const ENTRY_BODY_CONTEXT_CHAR_LIMIT: usize = 1_200;

pub(super) fn filter_and_cap_latest(
    mut entries: Vec<BoardEntry>,
    self_session_id: &str,
    cap: usize,
    self_workspace_id: Option<&str>,
) -> Vec<BoardEntry> {
    entries.retain(|entry| entry.origin_session_id.as_deref() != Some(self_session_id));
    entries.retain(|entry| coordination::entry_visible_for_workspace(entry, self_workspace_id));
    if entries.len() > cap {
        let start = entries.len() - cap;
        entries.drain(..start);
    }
    entries
}

pub(super) fn injection_text(entries: &[BoardEntry], match_keys: &[String]) -> String {
    let mut out = String::from(INJECTION_HEADER);
    for entry in entries {
        out.push_str(&format_entry_line(entry, match_keys));
    }
    out
}

pub(super) fn session_start_text(entries: &[BoardEntry], match_keys: &[String]) -> String {
    let mut out = String::from(SESSION_START_HEADER);
    if entries.is_empty() {
        out.push_str(NO_RECENT_POSTS_LINE);
    } else {
        for entry in entries {
            out.push_str(&format_entry_line(entry, match_keys));
        }
    }
    out.push('\n');
    out.push_str(user_prompt_reminder(false));
    out
}

/// The text of a session's start with `chars` fewer characters of Board posts,
/// or with as many fewer as there are. The oldest go first, and those meant for
/// this Session last.
pub(in crate::cli::hook) fn without_oldest_posts(text: &str, chars: usize) -> String {
    let Some(start) = text
        .find(SESSION_START_HEADER)
        .map(|at| at + SESSION_START_HEADER.len())
    else {
        return text.to_owned();
    };
    // A post is a line of its own and indented ones, so an empty line ends them.
    let length = text[start..]
        .find("\n\n")
        .map_or(text.len() - start, |at| at + 1);
    let (posts, rest) = text[start..].split_at(length);
    if posts == NO_RECENT_POSTS_LINE {
        return text.to_owned();
    }
    let mut kept: Vec<String> = Vec::new();
    for line in posts.split_inclusive('\n') {
        match kept.last_mut() {
            Some(post) if !line.starts_with("- ") => post.push_str(line),
            _ => kept.push(line.to_owned()),
        }
    }
    let for_me = format!("- {FOR_YOU_MARKER}");
    const NOTE: usize = 80;
    let (mut gone, mut left_out) = (0, 0);
    for mine in [false, true] {
        kept.retain(|post| {
            if gone >= chars + NOTE || post.starts_with(&for_me) != mine {
                return true;
            }
            gone += post.chars().count();
            left_out += 1;
            false
        });
    }
    format!(
        "{}- ({left_out} older posts are left out here: read `board.show`.)\n{}{rest}",
        &text[..start],
        kept.concat()
    )
}

/// The text of a session's start with the short rules for posts. The first
/// prompt brings them in full.
pub(in crate::cli::hook) fn with_short_post_rules(text: &str) -> String {
    text.replacen(user_prompt_reminder(false), user_prompt_reminder(true), 1)
}

pub(super) fn entry_targets_self(entry: &BoardEntry, match_keys: &[String]) -> bool {
    coordination::board_entry_targets_self(entry, match_keys)
}

pub(super) fn format_entry_line(entry: &BoardEntry, match_keys: &[String]) -> String {
    let branch = entry.origin_branch.as_deref().unwrap_or("-");
    let session_id = entry.origin_session_id.as_deref().unwrap_or("-");
    let prefix = if entry_targets_self(entry, match_keys) {
        FOR_YOU_MARKER
    } else {
        ""
    };
    let mut out = format!(
        "- {prefix}[{author} @ {branch} / {session}] ({kind})\n",
        prefix = prefix,
        author = entry.author_display_name(),
        branch = branch,
        session = session_id,
        kind = entry.kind.as_str(),
    );
    append_indented_body(
        &mut out,
        &truncate_body_for_context(&entry.body, ENTRY_BODY_CONTEXT_CHAR_LIMIT),
        "  ",
    );
    out
}

fn append_indented_body(out: &mut String, body: &str, indent: &str) {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        out.push_str(indent);
        out.push_str(line);
        out.push('\n');
    }
}

fn truncate_body_for_context(body: &str, limit: usize) -> String {
    if body.chars().count() <= limit {
        return body.to_string();
    }
    let mut truncated: String = body.chars().take(limit).collect();
    truncated.push_str("\n[truncated]");
    truncated
}

#[cfg(test)]
mod tests {
    use gwt_core::coordination::{
        AuthorKind, BoardEntry, BoardEntryKind, BoardMention, BoardMentionTargetKind,
    };

    use super::*;

    fn make_entry(target_owners: Vec<String>) -> BoardEntry {
        BoardEntry::new(
            AuthorKind::Agent,
            "OtherAgent",
            BoardEntryKind::Status,
            "test body",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_branch("feature/other")
        .with_origin_session_id("sess-other")
        .with_target_owners(target_owners)
    }

    #[test]
    fn format_entry_line_uses_for_you_marker_constant_for_self_targeted_entry() {
        let entry = make_entry(vec!["sess-1".into()]);
        let line = format_entry_line(&entry, &["sess-1".into()]);
        assert!(
            line.contains(FOR_YOU_MARKER),
            "expected FOR_YOU_MARKER prefix, got: {line}"
        );
        assert!(
            line.starts_with("- "),
            "entry line should start with bullet: {line}"
        );
    }

    #[test]
    fn format_entry_line_leads_with_the_immutable_agent_name() {
        let mut json = serde_json::to_value(make_entry(vec![])).unwrap();
        json["origin_agent_name"] = serde_json::json!("ミオ");
        let named: BoardEntry = serde_json::from_value(json).unwrap();
        assert!(format_entry_line(&named, &[])
            .contains("[ミオ (OtherAgent) @ feature/other / sess-other]"));
        assert!(format_entry_line(&make_entry(vec![]), &[]).contains("[OtherAgent @"));
    }

    #[test]
    fn format_entry_line_no_marker_for_broadcast_entry() {
        let entry = make_entry(vec![]);
        let line = format_entry_line(&entry, &["sess-1".into(), "feature/me".into()]);
        assert!(
            !line.contains(FOR_YOU_MARKER),
            "broadcast entry must not be highlighted, got: {line}"
        );
    }

    #[test]
    fn entry_targets_self_or_match_with_session_id() {
        let entry = make_entry(vec!["sess-1".into()]);
        assert!(entry_targets_self(&entry, &["sess-1".into()]));
        assert!(!entry_targets_self(&entry, &["sess-other".into()]));
    }

    #[test]
    fn entry_targets_self_or_match_with_typed_session_mention() {
        let entry = make_entry(vec![])
            .with_mention(BoardMention::new(BoardMentionTargetKind::Session, "sess-1"));
        assert!(entry_targets_self(&entry, &["session:sess-1".into()]));
        assert!(!entry_targets_self(&entry, &["session:sess-other".into()]));
    }

    #[test]
    fn entry_targets_self_or_match_with_typed_agent_mention() {
        let entry = make_entry(vec![])
            .with_mention(BoardMention::new(BoardMentionTargetKind::Agent, "codex"));
        assert!(entry_targets_self(&entry, &["agent:codex".into()]));
    }

    #[test]
    fn entry_targets_self_or_match_with_branch() {
        let entry = make_entry(vec!["feature/me".into()]);
        assert!(entry_targets_self(
            &entry,
            &["sess-1".into(), "feature/me".into()]
        ));
    }

    #[test]
    fn entry_targets_self_returns_false_when_target_owners_empty() {
        let entry = make_entry(vec![]);
        assert!(!entry_targets_self(
            &entry,
            &["sess-1".into(), "feature/me".into()]
        ));
    }

    #[test]
    fn filter_and_cap_latest_excludes_self_session_id() {
        let mut self_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Me",
            BoardEntryKind::Status,
            "self",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-self");
        self_entry.created_at = gwt_core::timestamp::UtcTimestamp::now();
        self_entry.updated_at = self_entry.created_at;
        let other_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Other",
            BoardEntryKind::Status,
            "other",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-other");

        let filtered = filter_and_cap_latest(vec![self_entry, other_entry], "sess-self", 20, None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].author, "Other");
    }

    #[test]
    fn filter_and_cap_latest_keeps_only_audience_matching_or_broadcast_entries() {
        let broadcast = BoardEntry::new(
            AuthorKind::Agent,
            "Agent",
            BoardEntryKind::Status,
            "broadcast",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-other");
        let scoped_match = BoardEntry::new(
            AuthorKind::Agent,
            "Agent",
            BoardEntryKind::Status,
            "scoped to ws-1",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-other")
        .with_audience(vec!["ws-1"]);
        let scoped_other = BoardEntry::new(
            AuthorKind::Agent,
            "Agent",
            BoardEntryKind::Status,
            "scoped to ws-2",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-other")
        .with_audience(vec!["ws-2"]);

        let entries = vec![broadcast, scoped_match, scoped_other];
        let filtered = filter_and_cap_latest(entries, "sess-self", 20, Some("ws-1"));

        assert_eq!(filtered.len(), 2);
        assert!(filtered.iter().any(|e| e.body == "broadcast"));
        assert!(filtered.iter().any(|e| e.body == "scoped to ws-1"));
        assert!(filtered.iter().all(|e| e.body != "scoped to ws-2"));
    }

    #[test]
    fn filter_and_cap_latest_unassigned_keeps_only_broadcast_entries() {
        let broadcast = BoardEntry::new(
            AuthorKind::Agent,
            "Agent",
            BoardEntryKind::Status,
            "broadcast",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-other");
        let scoped = BoardEntry::new(
            AuthorKind::Agent,
            "Agent",
            BoardEntryKind::Status,
            "scoped to ws-1",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-other")
        .with_audience(vec!["ws-1"]);

        let entries = vec![broadcast, scoped];
        let filtered = filter_and_cap_latest(entries, "sess-self", 20, None);

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].body, "broadcast");
    }

    #[test]
    fn injection_text_starts_with_header_and_renders_lines() {
        let entry = make_entry(vec![]);
        let text = injection_text(&[entry], &[]);
        assert!(text.starts_with("# Recent Board updates"));
        assert!(text.contains("[OtherAgent @ feature/other / sess-other]"));
    }

    #[test]
    fn format_entry_line_preserves_multiline_body_as_readable_block() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "OtherAgent",
            BoardEntryKind::Handoff,
            "Current state: phase 1 is complete.\n\nNext: pick up phase 2.\nRisk: verify Windows CI.",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_branch("feature/other")
        .with_origin_session_id("sess-other");

        let line = format_entry_line(&entry, &[]);

        assert!(
            line.starts_with("- [OtherAgent @ feature/other / sess-other] (handoff)\n"),
            "expected metadata header to be separate from body, got:\n{line}"
        );
        assert!(
            line.contains("  Current state: phase 1 is complete.\n  \n  Next: pick up phase 2.\n  Risk: verify Windows CI.\n"),
            "expected body block with preserved blank lines, got:\n{line}"
        );
    }

    #[test]
    fn format_entry_line_truncates_very_long_body_for_context_injection() {
        let long_body = format!("{}END", "a".repeat(1_600));
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "OtherAgent",
            BoardEntryKind::Status,
            long_body,
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_branch("feature/other")
        .with_origin_session_id("sess-other");

        let line = format_entry_line(&entry, &[]);

        assert!(
            line.contains("[truncated]"),
            "expected long body to be explicitly truncated, got:\n{line}"
        );
        assert!(
            !line.contains("END"),
            "expected tail beyond the context cap to be omitted, got:\n{line}"
        );
    }

    #[test]
    fn the_oldest_posts_make_room_first_and_those_for_this_session_last() {
        let post = |body: &str, owners: Vec<&str>| {
            let mut post = make_entry(owners.into_iter().map(String::from).collect());
            post.body = body.into();
            post
        };
        let posts = [
            post("for me", vec!["sess-1"]),
            post("old\n\nin two parts", vec![]),
            post("new", vec![]),
        ];
        let text = session_start_text(&posts, &["sess-1".into()]);
        let shorter = without_oldest_posts(&text, 1);
        assert!(shorter.chars().count() < text.chars().count(), "{shorter}");
        assert!(!shorter.contains("old") || !shorter.contains("in two parts"));
        for kept in ["for me", "older posts are left out", "Board Post Reminder"] {
            assert!(shorter.contains(kept), "{kept}: {shorter}");
        }
        let none = without_oldest_posts(&text, 10_000);
        assert!(
            none.contains("(3 older posts") && !none.contains("for me"),
            "{none}"
        );
        assert!(none.contains("Board Post Reminder"), "{none}");
        let empty = session_start_text(&[], &[]);
        assert_eq!(without_oldest_posts(&empty, 100), empty);
    }

    #[test]
    fn session_start_text_appends_user_prompt_reminder() {
        let text = session_start_text(&[], &[]);
        assert!(text.contains("(no recent posts from other Agents)"));
        assert!(text.contains("Board Post Reminder"));
    }
}
