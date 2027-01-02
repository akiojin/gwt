//! Pure planning core for `board-reminder`.
//!
//! [`plan_reminder`] decides what reminder text and reminders-sidecar
//! transition to emit for the three intent-boundary events. It is pure
//! (no IO) and takes preloaded Board entries plus the current reminders
//! sidecar through [`ReminderInputs`]. The IO wrapper lives in `mod.rs`.

use gwt_core::timestamp::UtcTimestamp;

use gwt_core::coordination::{BoardEntry, RemindersState};

use super::format::{filter_and_cap_latest, injection_text, session_start_text};
use super::texts::{
    format_language_directive, stop_reminder, user_prompt_reminder, SESSION_START_CAP,
    USER_PROMPT_DIFF_CAP,
};
use super::{HookOutput, IntentBoundaryEvent};

/// Pure inputs for [`plan_reminder`]. The caller is responsible for loading
/// Board entries (already filtered to the event's time window) and the
/// reminders sidecar; this function performs no IO.
#[derive(Debug, Clone)]
pub struct ReminderInputs {
    pub event: IntentBoundaryEvent,
    pub now: UtcTimestamp,
    pub self_session_id: String,
    pub display_name: String,
    /// Identifiers used to detect self-targeted entries (SPEC-1974 FR-041).
    /// Typically the session id, the active branch, and the agent display
    /// name; an entry whose `target_owners` contains any of these values is
    /// rendered with the structured marker (see `texts::FOR_YOU_MARKER`).
    /// Empty disables highlighting.
    pub self_match_keys: Vec<String>,
    /// Board entries preloaded for the event's window:
    /// - `SessionStart`: entries whose `updated_at` is within the last 24h.
    /// - `UserPromptSubmit`: entries whose `updated_at > last_injected_at`.
    /// - `Stop`: ignored (pass empty).
    pub recent_entries: Vec<BoardEntry>,
    pub reminders: RemindersState,
    /// Whether the current agent has posted a status entry within the
    /// configured redundancy window. Used to pick between the full and
    /// short reminder text.
    pub has_recent_own_status: bool,
    /// Resolved narrative-output language (`"ja"` or `"en"`) appended as a
    /// directive to agent-facing reminders. Stop reminders ignore this
    /// because they target the user, not the agent. The reminder bodies
    /// themselves are always English (Issue #4080); only the directive
    /// follows this value. SPEC-1933 FR-010.
    pub language: String,
    /// SPEC-2359 FR-098: workspace audience scoping. `None` means the
    /// current Agent is Unassigned (or affiliation has not yet been
    /// resolved), in which case only broadcast-audience entries are
    /// surfaced. `Some(id)` shows entries audienced to `id` plus
    /// broadcast.
    pub self_workspace_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReminderPlan {
    pub output: HookOutput,
    pub next_reminders: RemindersState,
}

/// Pure core: decide what to emit and how the reminders sidecar should
/// transition for the three intent-boundary events.
pub fn plan_reminder(inputs: ReminderInputs) -> ReminderPlan {
    match inputs.event {
        IntentBoundaryEvent::SessionStart => plan_session_start(inputs),
        IntentBoundaryEvent::UserPromptSubmit => plan_user_prompt_submit(inputs),
        IntentBoundaryEvent::Stop => plan_stop(inputs),
    }
}

fn plan_session_start(inputs: ReminderInputs) -> ReminderPlan {
    let entries = filter_and_cap_latest(
        inputs.recent_entries,
        &inputs.self_session_id,
        SESSION_START_CAP,
        inputs.self_workspace_id.as_deref(),
    );
    let mut text = session_start_text(&entries, &inputs.self_match_keys);
    text.push_str(&format_language_directive(&inputs.language));
    let mut next = inputs.reminders;
    next.last_injected_at = Some(inputs.now);
    ReminderPlan {
        output: HookOutput::hook_specific_additional_context(
            IntentBoundaryEvent::SessionStart,
            text,
        ),
        next_reminders: next,
    }
}

fn plan_user_prompt_submit(inputs: ReminderInputs) -> ReminderPlan {
    let entries = filter_and_cap_latest(
        inputs.recent_entries,
        &inputs.self_session_id,
        USER_PROMPT_DIFF_CAP,
        inputs.self_workspace_id.as_deref(),
    );

    let reminder = user_prompt_reminder(inputs.has_recent_own_status);

    let mut context = if entries.is_empty() {
        reminder.to_string()
    } else {
        format!(
            "{}\n\n{}",
            injection_text(&entries, &inputs.self_match_keys),
            reminder
        )
    };
    context.push_str(&format_language_directive(&inputs.language));

    let mut next = inputs.reminders;
    next.last_injected_at = Some(inputs.now);
    ReminderPlan {
        output: HookOutput::hook_specific_additional_context(
            IntentBoundaryEvent::UserPromptSubmit,
            context,
        ),
        next_reminders: next,
    }
}

fn plan_stop(inputs: ReminderInputs) -> ReminderPlan {
    let text = stop_reminder(inputs.has_recent_own_status);
    // Stop does not mutate last_injected_at: a diff injection on the next
    // UserPromptSubmit should still see entries posted after the last prompt.
    ReminderPlan {
        output: HookOutput::system_message(text),
        next_reminders: inputs.reminders,
    }
}

pub(super) fn plan_event(output: &HookOutput) -> IntentBoundaryEvent {
    match output {
        HookOutput::HookSpecificAdditionalContext { event, .. } => *event,
        HookOutput::SystemMessage(_) => IntentBoundaryEvent::Stop,
        HookOutput::PreToolUseAdditionalContext(_) => {
            unreachable!("tool advisories are not Board intent-boundary plans")
        }
        HookOutput::PreToolUsePermission { .. }
        | HookOutput::HermesContext(_)
        | HookOutput::Silent
        | HookOutput::StopBlock { .. } => {
            panic!("board reminder plans must emit intent-boundary output")
        }
    }
}

#[cfg(test)]
mod tests {
    use gwt_core::coordination::{AuthorKind, BoardEntry, BoardEntryKind};

    use super::*;

    fn entry_with_target(
        author: &str,
        kind: BoardEntryKind,
        body: &str,
        origin_branch: &str,
        origin_session: &str,
        timestamp: UtcTimestamp,
        target_owners: Vec<String>,
    ) -> BoardEntry {
        let mut e = BoardEntry::new(
            AuthorKind::Agent,
            author,
            kind,
            body,
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_branch(origin_branch)
        .with_origin_session_id(origin_session)
        .with_target_owners(target_owners);
        e.created_at = timestamp;
        e.updated_at = timestamp;
        e
    }

    fn entry(
        author: &str,
        kind: BoardEntryKind,
        body: &str,
        origin_branch: &str,
        origin_session: &str,
        timestamp: UtcTimestamp,
    ) -> BoardEntry {
        entry_with_target(
            author,
            kind,
            body,
            origin_branch,
            origin_session,
            timestamp,
            vec![],
        )
    }

    fn additional_context(output: &HookOutput) -> &str {
        match output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => text,
            other => panic!("expected additional context output, got {other:?}"),
        }
    }

    fn system_message(output: &HookOutput) -> &str {
        match output {
            HookOutput::SystemMessage(text) => text,
            other => panic!("expected system message output, got {other:?}"),
        }
    }

    #[test]
    fn plan_user_prompt_submit_contains_phase_and_do_not_guard() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(text.contains("phase"));
        assert!(text.contains("Do NOT"));
    }

    #[test]
    fn plan_stop_reminder_is_user_facing() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::Stop,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = system_message(&plan.output);
        assert!(text.contains("Stop"));
        assert!(text.contains("completed"));
        assert!(text.contains("Board"));
        assert!(text.contains("board.post"));
    }

    #[test]
    fn plan_user_prompt_submit_includes_coordination_axes() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);

        for axis in ["claim", "next", "blocked", "handoff", "decision"] {
            assert!(
                text.contains(axis),
                "USER_PROMPT_REMINDER should promote coordination axis '{axis}', got:\n{text}"
            );
        }
        assert!(text.contains("params.kind:\"claim\""));
        assert!(text.contains("params.kind:\"handoff\""));
        assert!(text.contains("params.targets"));
        assert!(text.contains("Choose the audience before posting"));
        assert!(text.contains("params.mentions"));
        assert!(text.contains("user:<id>"));
        assert!(text.contains("agent:<id>"));
    }

    #[test]
    fn plan_user_prompt_submit_promotes_readable_multiline_body_as_canonical_message() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);

        assert!(
            text.contains("The Board body is the canonical message"),
            "reminder should make body the canonical human/AI-readable message, got:\n{text}"
        );
        assert!(
            text.contains("Use short paragraphs or bullets"),
            "reminder should ask for readable multiline structure, got:\n{text}"
        );
        assert!(
            text.contains("Current state:"),
            "reminder should include a readable body shape example, got:\n{text}"
        );
    }

    #[test]
    fn plan_user_prompt_submit_includes_workspace_policy_guidance() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);

        assert!(text.contains("AGENTS.md is project-local"));
        assert!(text.contains("Do NOT create, switch, or delete branches"));
        assert!(text.contains("git worktree add"));
        assert!(text.contains("Start Work"));
    }

    #[test]
    fn plan_reminders_include_workspace_update_guidance() {
        let session_start = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::SessionStart,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let user_prompt = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: true,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let stop = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::Stop,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });

        for text in [
            additional_context(&session_start.output),
            additional_context(&user_prompt.output),
            system_message(&stop.output),
        ] {
            assert!(
                text.contains("workspace.update") || text.contains("params.purpose"),
                "{text}"
            );
            assert!(text.contains("Board"));
            assert!(text.contains("Work"));
        }
        assert!(
            !matches!(stop.output, HookOutput::StopBlock { .. }),
            "Work update reminder must not block Stop"
        );
    }

    #[test]
    fn plan_user_prompt_submit_short_reminder_mentions_coordination() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: true,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(text.contains("coordination"));
        assert!(text.contains("AGENTS.md is project-local"));
        assert!(text.contains("Do NOT create, switch, or delete branches"));
    }

    #[test]
    fn plan_session_start_marks_for_you_when_target_matches_session_id() {
        let now = UtcTimestamp::now();
        let other = entry_with_target(
            "OtherAgent",
            BoardEntryKind::Claim,
            "claim feature/foo migration",
            "feature/other",
            "sess-other",
            now,
            vec!["sess-1".into()],
        );

        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::SessionStart,
            now,
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec!["sess-1".into(), "feature/me".into(), "Codex".into()],
            recent_entries: vec![other],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        let entry_line = text
            .lines()
            .find(|line| line.contains("[OtherAgent @ feature/other / sess-other] (claim)"))
            .expect("entry header missing");
        assert!(
            entry_line.contains(">>"),
            "for-you marker missing on entry targeted at self session id: {entry_line}"
        );
        assert!(text.contains("  claim feature/foo migration"));
    }

    #[test]
    fn plan_session_start_marks_for_you_when_target_matches_branch() {
        let now = UtcTimestamp::now();
        let other = entry_with_target(
            "OtherAgent",
            BoardEntryKind::Handoff,
            "handing off to feature/me",
            "feature/other",
            "sess-other",
            now,
            vec!["feature/me".into()],
        );

        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::SessionStart,
            now,
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec!["sess-1".into(), "feature/me".into(), "Codex".into()],
            recent_entries: vec![other],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        let entry_line = text
            .lines()
            .find(|line| line.contains("[OtherAgent @ feature/other / sess-other] (handoff)"))
            .expect("entry header missing");
        assert!(
            entry_line.contains(">>"),
            "for-you marker missing on entry targeted at self branch: {entry_line}"
        );
        assert!(text.contains("  handing off to feature/me"));
    }

    #[test]
    fn plan_session_start_no_for_you_marker_when_target_owners_empty() {
        let now = UtcTimestamp::now();
        let other = entry(
            "OtherAgent",
            BoardEntryKind::Status,
            "broadcast status",
            "feature/other",
            "sess-other",
            now,
        );

        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::SessionStart,
            now,
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec!["sess-1".into(), "feature/me".into(), "Codex".into()],
            recent_entries: vec![other],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        let entry_line = text
            .lines()
            .find(|line| line.contains("[OtherAgent @ feature/other / sess-other] (status)"))
            .expect("entry header missing");
        assert!(
            !entry_line.contains(">>"),
            "broadcast entry must not be highlighted: {entry_line}"
        );
        assert!(text.contains("  broadcast status"));
    }

    #[test]
    fn plan_user_prompt_submit_short_reminder_when_redundant() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: true,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        assert!(additional_context(&plan.output).contains("posted to the Board recently"));
    }

    #[test]
    fn plan_session_start_excludes_self_and_renders_origin() {
        let now = UtcTimestamp::now();
        let entries = vec![
            entry(
                "Codex",
                BoardEntryKind::Status,
                "investigating broken test",
                "feature/other",
                "sess-other",
                now,
            ),
            entry(
                "Claude",
                BoardEntryKind::Status,
                "my own should be excluded",
                "feature/me",
                "sess-1",
                now,
            ),
        ];
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::SessionStart,
            now,
            self_session_id: "sess-1".into(),
            display_name: "Claude".into(),
            self_match_keys: vec![],
            recent_entries: entries,
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(text.contains("investigating broken test"));
        assert!(!text.contains("my own should be excluded"));
        assert!(text.contains("sess-other"));
        assert!(text.contains("feature/other"));
        assert_eq!(plan.next_reminders.last_injected_at, Some(now));
    }

    #[test]
    fn plan_user_prompt_submit_empty_diff_still_emits_reminder() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(text.contains("Board Post Reminder"));
        assert!(!text.contains("Recent Board updates"));
    }

    #[test]
    fn plan_session_start_appends_language_directive_for_en() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::SessionStart,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(
            text.contains("Use language: en"),
            "SessionStart reminder must contain language directive: {text}"
        );
        assert!(
            text.contains("in replies, questions, reports and narrative outputs"),
            "one setting covers all an agent writes: {text}"
        );
    }

    #[test]
    fn plan_session_start_appends_language_directive_for_ja() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::SessionStart,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "ja".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(
            text.contains("Use language: ja"),
            "SessionStart reminder with language=ja must instruct ja: {text}"
        );
        assert!(!text.contains("Use language: en"));
    }

    /// Issue #4080 AC-1 / AC-2: the reminder body stays English under a `ja`
    /// setting; only the narrative directive follows the setting.
    #[test]
    fn plan_user_prompt_submit_keeps_english_reminder_when_language_is_ja() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "ja".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);

        assert!(text.contains("Choose the audience before posting"));
        assert!(text.contains("Current state:"));
        assert!(text.contains("workspace.update"));
        assert!(text.contains("Use language: ja"));
        assert!(!text.contains("共有 Board"));
        assert!(!text.contains("現在の状態"));
    }

    #[test]
    fn plan_user_prompt_submit_short_keeps_english_reminder_when_language_is_ja() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: true,
            language: "ja".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);

        assert!(text.contains("You posted to the Board recently"));
        assert!(text.contains("Work is current state"));
        assert!(text.contains("Use language: ja"));
        assert!(!text.contains("最近 Board に投稿済み"));
    }

    #[test]
    fn plan_user_prompt_submit_appends_language_directive() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "ja".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(text.contains("Use language: ja"));
    }

    #[test]
    fn plan_user_prompt_submit_short_also_carries_language_directive() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: true,
            language: "ja".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(text.contains("You posted to the Board recently"));
        assert!(text.contains("Use language: ja"));
    }

    #[test]
    fn plan_stop_does_not_emit_language_directive() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::Stop,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "ja".to_string(),
            self_workspace_id: None,
        });
        let text = system_message(&plan.output);
        assert!(
            !text.contains("Use language:"),
            "Stop reminder is user-facing and must not include the agent language directive: {text}"
        );
    }

    #[test]
    fn plan_unknown_language_falls_back_to_en_in_directive() {
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::UserPromptSubmit,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "zh".to_string(),
            self_workspace_id: None,
        });
        let text = additional_context(&plan.output);
        assert!(text.contains("Use language: en"));
    }

    #[test]
    fn plan_stop_does_not_bump_last_injected_at() {
        let before = "2026-04-20T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let now = "2026-04-20T13:00:00Z".parse::<UtcTimestamp>().unwrap();
        let reminders = RemindersState {
            last_injected_at: Some(before),
            ..Default::default()
        };
        let plan = plan_reminder(ReminderInputs {
            event: IntentBoundaryEvent::Stop,
            now,
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![],
            reminders,
            has_recent_own_status: false,
            language: "en".to_string(),
            self_workspace_id: None,
        });
        assert_eq!(plan.next_reminders.last_injected_at, Some(before));
    }
}
