use super::*;
use serde_json::{json, Value};

fn lines(values: &[Value]) -> Vec<u8> {
    values
        .iter()
        .map(|v| format!("{v}\n"))
        .collect::<String>()
        .into_bytes()
}
fn claude_message(id: &str, role: &str, content: Value) -> Value {
    json!({"uuid":id,"sessionId":"conversation","cwd":"/work/project","type":role,
        "message":{"id":"shared-provider-message","role":role,"content":content}})
}
fn codex_meta() -> Value {
    json!({"type":"session_meta","payload":{"id":"conversation","cwd":"/work/project"}})
}
fn parse(agent: AgentId, records: &[Value]) -> PmConversationSnapshot {
    parse_native(
        &agent,
        &lines(records),
        "conversation",
        Path::new("/work/project"),
    )
}

/// The PM took these words for the user's, asked itself for a Q&A report and
/// showed them as the user's message.
#[test]
fn claude_going_on_after_a_limit_is_no_message_of_the_user() {
    let words = "Your claude.ai usage limit has reset. Continue the task you were working on when the limit was reached; do not repeat work that is already complete.";
    assert!(internal_prompt(words));
    assert!(!internal_prompt(&format!("{words} And tell me the time.")));
    assert!(!internal_prompt("Your claude.ai usage limit has reset."));
}

/// pm-conversation-home FR-075, AC-079.
/// Claude Code (seen on 2.1.358) writes its refusal as an answer. Home shows the
/// limit by itself, and what it does not show there stays in the chat.
#[test]
fn a_refusal_at_a_usage_limit_is_no_message_of_the_pm() {
    let refused = |id: &str, error: &str, text: &str| {
        let mut record = claude_message(id, "assistant", json!([{"type":"text","text":text}]));
        record["isApiErrorMessage"] = json!(true);
        record["error"] = json!(error);
        record["timestamp"] = json!("2026-12-30T12:00:00Z");
        record
    };
    let limit = "You've hit your 5-hour limit · resets 3:05pm (UTC)";
    let dated = "You've hit your weekly limit · resets Dec 31 at 6am (UTC)";
    let passed = "You've hit your session limit · resets 11am (UTC)";
    let key = "API Error: 400 You have reached your specified API usage limits. You will regain access on 2027-01-01 at 00:00 UTC.";
    let busy = "API Error: Server is temporarily limiting requests (not your usage limit)";
    let result = parse(
        AgentId::ClaudeCode,
        &[
            claude_message("asked", "user", json!("How is it going?")),
            refused("limit", "rate_limit", limit),
            refused("dated", "rate_limit", dated),
            // The clock it names can have passed, or be one of another zone.
            refused("passed", "rate_limit", passed),
            refused("busy", "rate_limit", busy),
            refused("key", "invalid_request", key),
            refused("sign-in", "authentication_failed", "Please run /login"),
            claude_message("quoted", "assistant", json!([{"type":"text","text":limit}])),
        ],
    );
    assert_eq!(result.availability, PmConversationAvailability::Ready);
    let shown: Vec<_> = result.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(shown, ["asked", "busy", "key", "sign-in", "quoted"]);
}

/// pm-conversation-home FR-075, AC-079. Codex writes its refusal into the record
/// that ends the turn, where the chat reads the failures of Codex.
#[test]
fn a_refusal_of_codex_at_a_usage_limit_is_no_message_of_the_pm() {
    let ended = |id: &str, why: &str| {
        json!({"type":"event_msg","timestamp":"2026-12-30T12:00:00Z","payload":{"type":"task_complete",
            "turn_id":id,"last_agent_message":null,"error":{"message":why,"codex_error_info":"other"}}})
    };
    let limit = "You've hit your usage limit. Upgrade to Pro or try again at 3:45 PM.";
    let dated = "You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage to purchase more credits or try again at Dec 31st, 2026 6:00 AM.";
    let passed = "You've hit your usage limit. Upgrade to Pro or try again at 11:00 AM.";
    let busy = "Selected model is at capacity. Please try a different model.";
    let quoted = json!({"type":"response_item","payload":{"type":"message","role":"assistant","id":"quoted",
        "phase":"final_answer","content":[{"type":"output_text","text":limit}]}});
    let result = parse(
        AgentId::Codex,
        &[
            codex_meta(),
            ended("limit", limit),
            ended("dated", dated),
            ended("passed", passed),
            ended("busy", busy),
            ended("sign-in", "Please log out and sign in again."),
            quoted,
        ],
    );
    assert_eq!(result.availability, PmConversationAvailability::Ready);
    let shown: Vec<_> = result.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(shown, ["failed-busy", "failed-sign-in", "quoted"]);
}

#[test]
fn native_record_excerpts_project_only_visible_conversation_text() {
    for (agent, fixture, user_id, assistant_id, user_text) in [
        (
            AgentId::ClaudeCode,
            include_bytes!("fixtures/claude-chat.jsonl").as_slice(),
            "claude-human",
            "claude-answer",
            "Human question",
        ),
        (
            AgentId::Codex,
            include_bytes!("fixtures/codex-chat.jsonl").as_slice(),
            "codex-human",
            "codex-answer",
            "Human question\nAdditional context",
        ),
    ] {
        let result = parse_native(&agent, fixture, "conversation", Path::new("/work/project"));
        let identity = serde_json::to_vec(&(agent.command(), "conversation", user_id)).unwrap();
        let source_id = format!("native:{}", gwt_core::pm_authorization::digest(&identity));
        let source_key = gwt_core::pm_authorization::digest(source_id.as_bytes());
        assert_eq!(result.availability, PmConversationAvailability::Ready);
        assert_eq!(result.conversation_id.as_deref(), Some("conversation"));
        assert_eq!(
            result.messages,
            vec![
                PmConversationMessage {
                    id: user_id.into(),
                    role: PmConversationRole::User,
                    text: user_text.into(),
                    timestamp: None,
                    source_key: Some(source_key.clone()),
                    author: None,
                },
                PmConversationMessage {
                    id: assistant_id.into(),
                    role: PmConversationRole::Assistant,
                    text: "Assistant reply".into(),
                    timestamp: None,
                    source_key: None,
                    author: None,
                },
            ],
            "{agent:?} must exclude internal records while preserving text block order"
        );
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(
            value["messages"][0]["source_key"], source_key,
            "{agent:?} human messages must match captured native sources"
        );
        assert!(value["messages"][1].get("source_key").is_none());
        assert!(!value.to_string().contains(&source_id));
        let mut legacy = value;
        legacy["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("source_key");
        let legacy: PmConversationSnapshot = serde_json::from_value(legacy).unwrap();
        assert!(serde_json::to_value(legacy).unwrap()["messages"][0]
            .get("source_key")
            .is_none());
    }
}

#[test]
fn claude_keeps_text_and_ignores_tools_meta_and_silent_cycles() {
    let mut meta = claude_message("meta", "user", json!("hidden reminder"));
    meta["isMeta"] = json!(true);
    let mut compact = claude_message("summary", "user", json!("hidden summary"));
    compact["isCompactSummary"] = json!(true);
    let mut notification = claude_message("notification", "user", json!("background finished"));
    notification["origin"] = json!({"kind":"task-notification"});
    let answer = claude_message(
        "answer",
        "assistant",
        json!([{"type":"text","text":"Answer"}]),
    );
    let result = parse(
        AgentId::ClaudeCode,
        &[
            claude_message("human", "user", json!("Explain the text '[gwt] hello'")),
            meta,
            compact,
            notification,
            claude_message(
                "thinking",
                "assistant",
                json!([{"type":"thinking","thinking":"private"}]),
            ),
            claude_message(
                "tool",
                "assistant",
                json!([{"type":"tool_use","name":"Bash"}]),
            ),
            claude_message(
                "result",
                "user",
                json!([{"type":"tool_result","content":"secret tool output"}]),
            ),
            answer.clone(),
            answer,
        ],
    );
    assert_eq!(result.availability, PmConversationAvailability::Ready);
    assert_eq!(
        result
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["Explain the text '[gwt] hello'", "Answer"]
    );
}

#[test]
fn codex_uses_response_items_only_and_deduplicates_item_ids() {
    let answer = json!({"type":"response_item","payload":{"type":"message","id":"a","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Answer"}]}});
    let result = parse(
        AgentId::Codex,
        &[
            codex_meta(),
            json!({"type":"response_item","payload":{"type":"message","id":"u","role":"user","content":[{"type":"input_text","text":"Question"}]}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","output":"secret"}}),
            json!({"type":"response_item","payload":{"type":"reasoning","summary":"private"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"instructions"}]}}),
            answer.clone(),
            answer,
            json!({"type":"event_msg","payload":{"type":"task_complete","last_agent_message":"Answer"}}),
        ],
    );
    assert_eq!(
        result
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["Question", "Answer"]
    );
}

/// Codex puts the text of a skill into the conversation in a person's name.
#[test]
fn codex_context_is_not_what_the_person_said() {
    let said = |id: &str, texts: &[&str]| {
        json!({"type":"response_item","payload":{"type":"message","id":id,"role":"user",
            "content": texts.iter().map(|text| json!({"type":"input_text","text":text})).collect::<Vec<_>>()}})
    };
    let skill = "<skill>\n<name>gwt-pm</name>\n<path>C:\\skills\\gwt-pm\\SKILL.md</path>\n---\nInternal steps.\n</skill>";
    let result = parse(
        AgentId::Codex,
        &[
            codex_meta(),
            said("rules", &["# AGENTS.md instructions for C:\\work\n\n<INSTRUCTIONS>\nRules\n</INSTRUCTIONS>"]),
            said("skill", &[skill]),
            said("both", &["<environment_context>\n</environment_context>", "Start the first task"]),
            said("about", &["<skill> does not load. Why?"]),
            said("hook", &["<hook_prompt hook_run_id=\"run-1\">Resident PM loop: run one cycle before stopping. a &amp; b</hook_prompt>"]),
            said("hooks", &["What is a <hook_prompt >?"]),
        ],
    );
    assert_eq!(
        result
            .messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        [
            "Start the first task",
            "<skill> does not load. Why?",
            "What is a <hook_prompt >?"
        ]
    );
}

#[test]
fn codex_excludes_explicit_nonhuman_origins() {
    let row = json!({"type":"response_item","payload":{"type":"message","id":"human",
        "role":"user","origin":{"kind":"human"},"content":[{"type":"input_text","text":"A real question"}]}});
    let mut outer = row.clone();
    outer["payload"]["id"] = json!("outer-automation");
    outer["origin"] = json!({"kind":"task-notification"});
    let mut inner = row.clone();
    inner["payload"]["id"] = json!("inner-automation");
    inner["payload"]["origin"] = json!({"kind":"task-notification"});
    let result = parse(AgentId::Codex, &[codex_meta(), row, outer, inner]);
    assert_eq!(
        result
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["human"]
    );
}

#[test]
fn reports_only_turns_are_hidden_in_both_native_conversations() {
    const REPORTS_ONLY: &str = "[gwt] Reports only";
    let codex_message = |id: &str, role: &str, text: &str| {
        let block = if role == "user" {
            "input_text"
        } else {
            "output_text"
        };
        json!({"type":"response_item","payload":{"type":"message","id":id,
            "role":role,"content":[{"type":block,"text":text}]}})
    };
    for result in [
        parse(
            AgentId::ClaudeCode,
            &[
                claude_message("question", "user", json!(REPORTS_ONLY)),
                claude_message("reply", "assistant", json!("Here is my answer.")),
                claude_message("routine", "assistant", json!(REPORTS_ONLY)),
                claude_message("completed", "assistant", json!("The work is complete.")),
            ],
        ),
        parse(
            AgentId::Codex,
            &[
                codex_meta(),
                codex_message("question", "user", REPORTS_ONLY),
                codex_message("reply", "assistant", "Here is my answer."),
                codex_message("routine", "assistant", REPORTS_ONLY),
                codex_message("completed", "assistant", "The work is complete."),
            ],
        ),
    ] {
        assert_eq!(
            result
                .messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["question", "reply", "completed"]
        );
    }
}

#[test]
fn metadata_identity_is_required_before_text_is_disclosed() {
    let mut wrong = codex_meta();
    wrong["payload"]["id"] = json!("foreign");
    let mut foreign = claude_message("u", "user", json!("private"));
    foreign["cwd"] = json!("/other/project");
    for snapshot in [
        parse(AgentId::Codex, &[wrong]),
        parse(AgentId::ClaudeCode, &[foreign]),
        parse(
            AgentId::Codex,
            &[
                json!({"type":"response_item","payload":{"type":"message","id":"u","role":"user","content":[{"type":"input_text","text":"private"}]}}),
            ],
        ),
    ] {
        assert_eq!(
            snapshot.availability,
            PmConversationAvailability::Unavailable
        );
        assert!(snapshot.messages.is_empty());
    }
}

#[test]
fn missing_conversation_and_unsupported_provider_have_explicit_states() {
    let mut session = Session::new(Path::new("/work/project"), "work/test", AgentId::ClaudeCode);
    assert_eq!(
        read_for_session(&session).availability,
        PmConversationAvailability::Waiting
    );
    session.agent_id = AgentId::OpenCode;
    assert_eq!(
        read_for_session(&session).availability,
        PmConversationAvailability::Unsupported
    );
}

/// The tools whose own store gwt does not read: the hooks keep the words.
#[test]
fn a_pm_on_any_tool_has_its_conversation_on_home() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
    std::fs::create_dir_all(&worktree).unwrap();
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let hook = |session: &Session, provider: &str, event: &str, input: serde_json::Value| {
        crate::cli::hook::provider_event::handle_with_input(
            provider,
            event,
            &input.to_string(),
            &worktree,
            Some(&session.id),
        )
        .unwrap();
    };
    for (agent, provider, asked, answered) in [
        (
            AgentId::OpenCode,
            "opencode",
            "chat.message",
            "session.idle",
        ),
        (
            AgentId::OpenClaw,
            "openclaw",
            "before_prompt_build",
            "agent_end",
        ),
        (AgentId::Hermes, "hermes", "pre_llm_call", "post_llm_call"),
    ] {
        let conversation = format!("ses_{provider}");
        let mut session = Session::new(&worktree, "work/pm", agent.clone());
        session.agent_session_id = Some(conversation.clone());
        session.save(&sessions).unwrap();
        assert_eq!(
            read_for_session(&session).availability,
            PmConversationAvailability::Waiting
        );
        let start = crate::pm_registry::pm_bootstrap_prompt(&agent);
        for (words, answer) in [
            (start, "Ready."),
            ("進み具合は？", "**2件**が終わりました。"),
        ] {
            hook(
                &session,
                provider,
                asked,
                json!({"session_id": conversation, "prompt": words}),
            );
            // OpenClaw reports the end of a turn more than once.
            for _ in 0..2 {
                hook(
                    &session,
                    provider,
                    answered,
                    json!({"session_id": conversation, "last_assistant_message": answer}),
                );
            }
        }
        let snapshot = read_for_session(&session);
        assert_eq!(snapshot.availability, PmConversationAvailability::Ready);
        let words = snapshot
            .messages
            .iter()
            .map(|message| (message.role.clone(), message.text.as_str()))
            .collect::<Vec<_>>();
        // gwt starting the PM is not something the user said.
        assert_eq!(
            words,
            [
                (PmConversationRole::Assistant, "Ready."),
                (PmConversationRole::User, "進み具合は？"),
                (PmConversationRole::Assistant, "**2件**が終わりました。"),
            ],
            "{provider}"
        );
        assert!(snapshot.messages.iter().all(|m| m.timestamp.is_some()));
    }

    // An agent's own worktree keeps nothing.
    let agent = Session::new(&repo, "work/issue-1", AgentId::OpenCode);
    agent.save(&sessions).unwrap();
    recorded::keep(&agent.id, "ses_agent", PmConversationRole::User, "Go").unwrap();
    let records = worktree.parent().unwrap().join("conversations");
    assert_eq!(std::fs::read_dir(records).unwrap().count(), 3);
}

#[test]
fn a_record_that_was_cut_short_loses_only_its_last_turn() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ses.jsonl");
    std::fs::write(&file, "{\"conversation\":\"ses\",\"id\"").unwrap();
    // The broken line cannot be read as JSON, so the reader would refuse the
    // whole store. The writer drops it.
    recorded::append(&file, "ses", PmConversationRole::User, "Still here").unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("Still here"));
}

#[test]
fn task_reconciliation_wakes_remain_internal_and_preserve_human_text() {
    let suffix = format!(
        " {} {} {}",
        crate::pm_registry::PM_STEERING_WAKE_CLAUSE,
        crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE,
        crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE
    );
    let periodic = crate::pm_registry::PM_PERIODIC_WAKE_INSTRUCTION;
    let still = crate::pm_registry::PM_STILL_WAKE_INSTRUCTION;
    let again = crate::pm_registry::PM_AGAIN_WAKE_INSTRUCTION;
    let delta = "[gwt] Monitor activity while the PM was idle (needs_human:42). Reconcile now: fresh `issue.monitor.status`, triage new items, inventory PRs with `pr.list` (stale/SUPERSEDED/owner-closed rows: digest, never auto-close).";
    let due = crate::pm_quiet::Reason::Due(vec!["weekly review".into()]).instruction();
    for base in [periodic, again, still, &due, delta] {
        let old = format!("{base}{suffix}");
        let new = format!(
            "{base} Read `pm.request_tasks.read`; absent or unreadable is unresolved.{suffix}"
        );
        assert!(
            single_internal_prompt(&old),
            "legacy wake must remain internal"
        );
        assert!(
            single_internal_prompt(&new),
            "task-aware wake must remain internal"
        );
        assert!(internal_prompt(&new));
        assert!(internal_prompt(&format!(
            "{new} UNRESOLVED BLOCKED ESCALATIONS (1) — follow up"
        )));
        assert!(!internal_prompt(&format!("{new}\nPlease explain")));
    }
}

#[test]
fn known_internal_prompts_are_hidden_without_erasing_human_mentions() {
    let wake = format!("[gwt] Scheduled supervision tick: reconcile now — read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close). {} {} {}", crate::pm_registry::PM_STEERING_WAKE_CLAUSE, crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE, crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE);
    let portable_wake = format!("[gwt] Scheduled supervision tick: reconcile now: read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close). {} {} {}", crate::pm_registry::PM_STEERING_WAKE_CLAUSE, crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE, crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE);
    let quoted_wake = format!("Explain this notification: {portable_wake}");
    let mixed_wake = format!("{portable_wake}\nこれは何を意味しますか？");
    let combined_wake = format!("{portable_wake}\n$gwt-pm");
    let mixed_combined_wake = format!("{portable_wake}\n説明してください\n$gwt-pm");
    let delivery = crate::pm_registry::protected_pm_delivery_prompt(
        "00000000-0000-4000-8000-000000000001",
        "injected",
    )
    .unwrap();
    let result = parse(
        AgentId::ClaudeCode,
        &[
            claude_message("bootstrap", "user", json!("$gwt-pm")),
            claude_message("wake", "user", json!(wake)),
            claude_message("portable-wake", "user", json!(portable_wake)),
            claude_message("delivery", "user", json!(delivery)),
            claude_message("human", "user", json!("[gwt] please explain this prefix")),
            claude_message("quoted-wake", "user", json!(quoted_wake)),
            claude_message("mixed-wake", "user", json!(mixed_wake)),
            claude_message("combined-wake", "user", json!(combined_wake)),
            claude_message("mixed-combined-wake", "user", json!(mixed_combined_wake)),
        ],
    );
    assert_eq!(
        result
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        [
            "[gwt] please explain this prefix",
            quoted_wake.as_str(),
            mixed_wake.as_str(),
            mixed_combined_wake.as_str(),
        ]
    );
}

#[test]
fn missing_store_and_partial_append_do_not_expose_unverified_text() {
    let directory = tempfile::tempdir().unwrap();
    let missing = read_path(
        &AgentId::Codex,
        &directory.path().join("missing.jsonl"),
        "conversation",
        Path::new("/work/project"),
    );
    assert_eq!(missing.availability, PmConversationAvailability::Waiting);
    let mut bytes = lines(&[codex_meta()]);
    bytes.extend_from_slice(b"{\"type\":\"response_item\"");
    let result = parse_native(
        &AgentId::Codex,
        &bytes,
        "conversation",
        Path::new("/work/project"),
    );
    assert_eq!(result.availability, PmConversationAvailability::Ready);
    assert!(result.messages.is_empty());
}

#[test]
fn large_tool_only_cycle_keeps_the_last_visible_exchange() {
    let result = parse(
        AgentId::Codex,
        &[
            codex_meta(),
            json!({"type":"response_item","payload":{"type":"message","id":"u","role":"user","content":[{"type":"input_text","text":"Question"}]}}),
            json!({"type":"response_item","payload":{"type":"message","id":"a","role":"assistant","content":[{"type":"output_text","text":"Answer"}]}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","output":"x".repeat(MAX_TEXT_BYTES + 100)}}),
        ],
    );
    assert_eq!(result.availability, PmConversationAvailability::Ready);
    assert_eq!(
        result
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["Question", "Answer"]
    );
}

#[test]
fn stop_feedback_metadata_cannot_render_or_invalidate_verified_chat() {
    let feedback =
        "Stop hook feedback:\nResident PM loop: run one cycle before stopping. Internal contract.";
    let result = parse(
        AgentId::ClaudeCode,
        &[
            claude_message("u", "user", json!("Please explain the Stop hook.")),
            // Native Stop feedback is meta. Its omitted identity must not poison
            // an otherwise verified conversation, nor count as proof of identity.
            json!({"type":"user","uuid":"hook","isMeta":true,"message":{"role":"user","content":feedback}}),
            claude_message(
                "a",
                "assistant",
                json!([{"type":"text","text":"The phrase Resident PM loop: run one cycle before stopping. comes from a hook."}]),
            ),
        ],
    );
    assert_eq!(result.availability, PmConversationAvailability::Ready);
    assert_eq!(result.messages.len(), 2);
    assert!(result
        .messages
        .iter()
        .all(|message| !message.text.starts_with("Stop hook feedback:")));
    let only_meta = parse(
        AgentId::ClaudeCode,
        &[json!({"type":"user","isMeta":true,"message":{"role":"user","content":feedback}})],
    );
    assert_eq!(
        only_meta.availability,
        PmConversationAvailability::Unavailable
    );
    let codex = parse(
        AgentId::Codex,
        &[
            codex_meta(),
            json!({"type":"response_item","payload":{"type":"message","id":"d","role":"developer","content":[{"type":"input_text","text":feedback}]}}),
        ],
    );
    assert!(codex.messages.is_empty());
}

#[test]
fn canonical_pm_runtime_cwd_is_allowed_without_accepting_other_directories() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(Path::new("/fixture"));
    let runtime = crate::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).unwrap();
    let foreign_worktree =
        crate::pm_registry::pm_worktree_path_for_repo_path(Path::new("/foreign"));
    let foreign_runtime =
        crate::pm_registry::pm_runtime_dir_for_pm_worktree(&foreign_worktree).unwrap();
    for agent in [AgentId::ClaudeCode, AgentId::Codex] {
        for (cwd, expected) in [
            (runtime.clone(), PmConversationAvailability::Ready),
            (
                worktree.parent().unwrap().join("scratch"),
                PmConversationAvailability::Unavailable,
            ),
            (
                foreign_runtime.clone(),
                PmConversationAvailability::Unavailable,
            ),
        ] {
            let records = if agent == AgentId::ClaudeCode {
                vec![
                    json!({"type":"user","uuid":"u","sessionId":"conversation","cwd":cwd,
                    "message":{"role":"user","content":"Question"}}),
                ]
            } else {
                vec![
                    json!({"type":"session_meta","payload":{"id":"conversation","cwd":cwd}}),
                    json!({"type":"response_item","payload":{"type":"message","id":"u","role":"user","content":[{"type":"input_text","text":"Question"}]}}),
                ]
            };
            let result = parse_native(&agent, &lines(&records), "conversation", &worktree);
            assert_eq!(result.availability, expected, "{agent:?}");
            assert_eq!(
                result.messages.len(),
                usize::from(expected == PmConversationAvailability::Ready)
            );
        }
    }
    assert!(!same_path(
        Path::new("/untrusted/pm/runtime"),
        Path::new("/untrusted/pm/worktree")
    ));
}

#[test]
fn reader_only_parses_appended_complete_records() {
    use std::io::Write;
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
    let dir = home.path().join("projects/project");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("conversation.jsonl");
    let first = lines(&[claude_message("u", "user", json!("Question"))]);
    std::fs::write(&path, &first).unwrap();
    let mut session = Session::new(Path::new("/work/project"), "pm", AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".to_owned());
    let mut reader = PmConversationReader::default();
    assert_eq!(reader.read_for_session(&session).messages.len(), 1);
    assert_eq!(reader.processed_bytes, first.len() as u64);
    assert_eq!(reader.read_for_session(&session).messages.len(), 1);
    assert_eq!(
        reader.processed_bytes,
        first.len() as u64,
        "unchanged source must not be reparsed"
    );
    let answer = lines(&[claude_message(
        "a",
        "assistant",
        json!([{"type":"text","text":"Answer"}]),
    )]);
    let split = answer.len() / 2;
    let mut output = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    output.write_all(&answer[..split]).unwrap();
    assert_eq!(reader.read_for_session(&session).messages.len(), 1);
    assert_eq!(
        reader.processed_bytes,
        first.len() as u64,
        "a partial record is not committed"
    );
    output.write_all(&answer[split..]).unwrap();
    assert_eq!(reader.read_for_session(&session).messages.len(), 2);
    assert_eq!(
        reader.processed_bytes,
        (first.len() + answer.len()) as u64,
        "only new complete record bytes are parsed"
    );
}

/// One record gwt cannot read hides itself, not the conversation, and the
/// reader does not go back to the start of the file for it.
#[test]
fn an_unreadable_record_hides_only_itself() {
    use std::io::Write;
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let answer = lines(&[claude_message(
        "a",
        "assistant",
        json!([{"type":"text","text":"Answer"}]),
    )]);
    let oversized = lines(&[claude_message(
        "big",
        "user",
        json!([{"type":"tool_result","content":"x".repeat(2 * MAX_RECORD_BYTES as usize)}]),
    )]);
    for unreadable in [oversized, b"{broken\n".to_vec()] {
        let home = tempfile::tempdir().unwrap();
        let _home =
            gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
        let dir = home.path().join("projects/project");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("conversation.jsonl");
        let mut written = lines(&[claude_message("u", "user", json!("Question"))]);
        written.extend(&unreadable[..unreadable.len() - 1]);
        std::fs::write(&path, &written).unwrap();
        let mut session = Session::new(Path::new("/work/project"), "pm", AgentId::ClaudeCode);
        session.agent_session_id = Some("conversation".to_owned());
        let mut reader = PmConversationReader::default();
        let half_written = reader.read_for_session(&session);
        assert_eq!(half_written.messages.len(), 1);
        assert_eq!(
            half_written.detail, None,
            "a record being written is not lost"
        );

        let mut output = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        output.write_all(b"\n").unwrap();
        output.write_all(&answer).unwrap();
        let shown = reader.read_for_session(&session);
        assert_eq!(shown.availability, PmConversationAvailability::Ready);
        assert_eq!(shown.messages.len(), 2);
        assert!(shown.detail.unwrap().contains("not shown"));
        assert_eq!(
            reader.processed_bytes,
            (written.len() + 1 + answer.len()) as u64,
            "every complete record is read once"
        );
    }
}

#[test]
fn reader_resets_for_truncation_replacement_and_same_length_rewrite() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
    let dir = home.path().join("projects/project");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("conversation.jsonl");
    let content = |text: &str| lines(&[claude_message("u", "user", json!(text))]);
    std::fs::write(&path, content("Long original message")).unwrap();
    let mut session = Session::new(Path::new("/work/project"), "pm", AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".to_owned());
    let mut reader = PmConversationReader::default();
    assert_eq!(
        reader.read_for_session(&session).messages[0].text,
        "Long original message"
    );
    std::fs::write(&path, content("A")).unwrap();
    assert_eq!(reader.read_for_session(&session).messages[0].text, "A");
    let replacement = dir.join("replacement");
    std::fs::write(&replacement, content("B")).unwrap();
    std::fs::rename(&replacement, &path).unwrap();
    assert_eq!(reader.read_for_session(&session).messages[0].text, "B");
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, content("C")).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified + std::time::Duration::from_secs(1))
        .unwrap();
    assert_eq!(reader.read_for_session(&session).messages[0].text, "C");
}

/// Coarse filesystem clocks (e.g. a 15.6 ms Windows tick) can give a
/// same-length replacement the exact length and timestamps of the file it
/// replaces; only the file identity tells the generations apart.
#[test]
fn reader_resets_for_replacement_with_identical_length_and_timestamps() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
    let dir = home.path().join("projects/project");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("conversation.jsonl");
    let content = |text: &str| lines(&[claude_message("u", "user", json!(text))]);
    std::fs::write(&path, content("A")).unwrap();
    let mut session = Session::new(Path::new("/work/project"), "pm", AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".to_owned());
    let mut reader = PmConversationReader::default();
    assert_eq!(reader.read_for_session(&session).messages[0].text, "A");
    let original = std::fs::metadata(&path).unwrap();
    let replacement = dir.join("replacement");
    std::fs::write(&replacement, content("B")).unwrap();
    let times = std::fs::FileTimes::new().set_modified(original.modified().unwrap());
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, original.created().unwrap());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_times(times)
        .unwrap();
    std::fs::rename(&replacement, &path).unwrap();
    assert_eq!(reader.read_for_session(&session).messages[0].text, "B");
}

#[test]
fn reader_does_not_reuse_another_identity_home_or_source() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
    let dir = home.path().join("projects/project");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("conversation.jsonl");
    std::fs::write(
        &path,
        lines(&[claude_message("u", "user", json!("Original"))]),
    )
    .unwrap();
    let mut session = Session::new(Path::new("/work/project"), "pm", AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".to_owned());
    let mut reader = PmConversationReader::default();
    assert_eq!(
        reader.read_for_session(&session).messages[0].text,
        "Original"
    );
    let moved = home.path().join("projects/moved");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::rename(&path, moved.join("conversation.jsonl")).unwrap();
    assert_eq!(
        reader.read_for_session(&session).messages[0].text,
        "Original"
    );
    session.worktree_path = "/foreign".into();
    assert_eq!(
        reader.read_for_session(&session).availability,
        PmConversationAvailability::Unavailable
    );
    session.worktree_path = "/work/project".into();
    assert_eq!(
        reader.read_for_session(&session).messages[0].text,
        "Original"
    );
    session.agent_session_id = Some("replacement".to_owned());
    assert_eq!(
        reader.read_for_session(&session).availability,
        PmConversationAvailability::Waiting
    );
    session.agent_session_id = Some("conversation".to_owned());
    assert_eq!(
        reader.read_for_session(&session).messages[0].text,
        "Original"
    );
    let other_home = tempfile::tempdir().unwrap();
    let _other_home =
        gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", other_home.path());
    let other_dir = other_home.path().join("projects/project");
    std::fs::create_dir_all(&other_dir).unwrap();
    std::fs::write(
        other_dir.join("conversation.jsonl"),
        lines(&[claude_message("u", "user", json!("Other home"))]),
    )
    .unwrap();
    assert_eq!(
        reader.read_for_session(&session).messages[0].text,
        "Other home"
    );
    let codex_dir = other_home.path().join("sessions/2026/10/03");
    std::fs::create_dir_all(&codex_dir).unwrap();
    std::fs::write(codex_dir.join("rollout-conversation.jsonl"), lines(&[
        codex_meta(),
        json!({"type":"response_item","payload":{"type":"message","id":"u","role":"user","content":[{"type":"input_text","text":"Other provider"}]}}),
    ])).unwrap();
    session.agent_id = AgentId::Codex;
    session.codex_auth_root = Some(gwt_agent::CodexAuthRoot {
        path: other_home.path().to_owned(),
        origin: gwt_agent::CodexAuthRootOrigin::CallerEnv,
    });
    assert_eq!(
        reader.read_for_session(&session).messages[0].text,
        "Other provider"
    );
}

#[test]
fn home_reads_older_pages_by_message_id_without_reparsing_the_transcript() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
    let dir = home.path().join("projects/project");
    std::fs::create_dir_all(&dir).unwrap();
    let records: Vec<_> = (0..251)
        .map(|index| claude_message(&index.to_string(), "user", json!("Message")))
        .collect();
    std::fs::write(dir.join("conversation.jsonl"), lines(&records)).unwrap();
    let mut session = Session::new(Path::new("/work/project"), "pm", AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".to_owned());
    let mut reader = PmConversationReader::default();

    let latest = reader.read_home_page(&session, None);
    assert_eq!(latest.latest.messages.len(), 50);
    assert_eq!(latest.latest.messages[0].id, "201");
    assert!(latest.has_older);
    let processed = reader.processed_bytes;

    let older = reader.read_home_page(&session, Some("201"));
    assert_eq!(older.latest, latest.latest);
    assert_eq!(older.older_messages.len(), 50);
    assert_eq!(older.older_messages[0].id, "151");
    assert_eq!(older.older_messages[49].id, "200");
    assert!(older.has_older);

    let first = reader.read_home_page(&session, Some("1"));
    assert_eq!(first.older_messages.len(), 1);
    assert_eq!(first.older_messages[0].id, "0");
    assert!(!first.has_older);
    assert_eq!(reader.processed_bytes, processed);
    assert_eq!(
        reader.read_for_session(&session).messages.len(),
        MAX_MESSAGES
    );
}

/// Issue #6476: Claude Code keeps a long message as a pasted one.
#[test]
fn a_page_shows_a_long_message_as_it_was_written() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
    let dir = home.path().join("projects/project");
    std::fs::create_dir_all(&dir).unwrap();
    let pasted =
        "\n\n<pasted_content id=\"c676\">\nFirst\n\nSecond\n</pasted_content id=\"c676\">\n";
    // gwt typed behind words that waited in the input line.
    let id = "72fc3cd4-ad49-43e3-bf3d-d791357643a3";
    let tick = crate::pm_registry::protected_pm_delivery_prompt(id, "Look at #4.").unwrap();
    let both = format!("Where is it?{}", tick.trim_end());
    let records = [
        claude_message("1", "user", json!(pasted)),
        claude_message("2", "user", json!(" Short ")),
        claude_message("3", "user", json!(both)),
        claude_message("4", "user", json!(tick)),
    ];
    std::fs::write(dir.join("conversation.jsonl"), lines(&records)).unwrap();
    let mut session = Session::new(Path::new("/work/project"), "pm", AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".to_owned());
    let mut reader = PmConversationReader::default();
    let native: Vec<_> = (reader.read_for_session(&session).messages.into_iter())
        .map(|message| message.text)
        .collect();
    let shown: Vec<_> = (reader
        .read_home_page(&session, None)
        .latest
        .messages
        .into_iter())
    .map(|message| message.text)
    .collect();
    assert_eq!(shown[0], "First\n\nSecond");
    assert_eq!(shown[1], native[1]);
    assert_eq!(shown[2..], ["Where is it?"]);
    assert!(native[0].contains("<pasted_content"), "{native:?}");
}

/// Issue #8086: Claude records a message submitted while the PM is mid-turn
/// as a `queued_command` attachment instead of a `user` record. It is the
/// owner's turn, so every reader of the native history shows it; generated
/// queued commands stay hidden.
#[test]
fn claude_shows_owner_messages_absorbed_mid_turn() {
    fn queued(id: &str, prompt: &str, origin: Value, human_turn: Option<bool>) -> Value {
        let mut attachment = json!({"type":"queued_command","prompt":prompt,"commandMode":"prompt",
            "source_uuid":format!("{id}-source"),"origin":origin,"timestamp":"2026-11-28T06:00:00.000Z"});
        if let Some(human_turn) = human_turn {
            attachment["humanTurn"] = json!(human_turn);
        }
        json!({"uuid":id,"sessionId":"conversation","cwd":"/work/project","type":"attachment",
            "isSidechain":false,"timestamp":"2026-11-28T06:00:00.100Z","attachment":attachment})
    }
    let hook = json!({"uuid":"hook","sessionId":"conversation","cwd":"/work/project","type":"attachment",
        "attachment":{"type":"hook_additional_context","content":["hidden hook context"]}});
    let result = parse(
        AgentId::ClaudeCode,
        &[
            claude_message("first", "user", json!("First request")),
            claude_message("working", "assistant", json!([{"type":"text","text":"Working"}])),
            queued("owner", "Owner follow-up", json!({"kind":"human"}), Some(true)),
            queued(
                "notification",
                "<task-notification>\n<task-id>t</task-id>\n<status>completed</status>\n<summary>done</summary>\n</task-notification>",
                json!({"kind":"task-notification"}),
                None,
            ),
            queued("unmarked", "Not a human turn", json!({"kind":"human"}), None),
            queued("wake", "$gwt-pm", json!({"kind":"human"}), Some(true)),
            hook,
            claude_message("reply", "assistant", json!([{"type":"text","text":"Reply"}])),
        ],
    );
    assert_eq!(result.availability, PmConversationAvailability::Ready);
    let visible: Vec<_> = result
        .messages
        .iter()
        .map(|message| {
            (
                message.id.as_str(),
                message.role.clone(),
                message.text.as_str(),
            )
        })
        .collect();
    assert_eq!(
        visible,
        [
            ("first", PmConversationRole::User, "First request"),
            ("working", PmConversationRole::Assistant, "Working"),
            ("owner", PmConversationRole::User, "Owner follow-up"),
            ("reply", PmConversationRole::Assistant, "Reply"),
        ]
    );
    let owner = &result.messages[2];
    assert_eq!(owner.timestamp.as_deref(), Some("2026-11-28T06:00:00.000Z"));
    assert!(
        owner.source_key.is_some(),
        "an owner turn is a native request source"
    );
}

#[test]
fn claude_queued_owner_message_requires_this_conversation_identity() {
    let foreign = json!({"uuid":"owner","sessionId":"other","cwd":"/work/project","type":"attachment",
        "attachment":{"type":"queued_command","prompt":"Owner follow-up","commandMode":"prompt",
            "origin":{"kind":"human"},"humanTurn":true}});
    let result = parse(
        AgentId::ClaudeCode,
        &[
            claude_message("first", "user", json!("First request")),
            foreign,
        ],
    );
    assert_eq!(result.availability, PmConversationAvailability::Unavailable);
}
