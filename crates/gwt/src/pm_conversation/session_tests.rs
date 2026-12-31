//! An agent Session's conversation: words, and the work folded between them.

use super::*;
use crate::pm_conversation::session::command_title;
use serde_json::{json, Value};
use std::io::Write;

const CWD: &str = "/work/project";

struct Fixture {
    _env: gwt_core::test_support::EnvLockGuard,
    _claude: gwt_core::test_support::ScopedEnvOverride,
    _codex: gwt_core::test_support::ScopedEnvOverride,
    _grok: gwt_core::test_support::ScopedEnvOverride,
    home: tempfile::TempDir,
    session: Session,
    path: PathBuf,
    reader: PmConversationReader,
}

fn fixture(agent: AgentId, records: &[Value]) -> Fixture {
    let env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let claude = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
    let codex = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", home.path());
    let grok = gwt_core::test_support::ScopedEnvOverride::set("GROK_HOME", home.path());
    let id = "11111111-2222-4333-8444-555555555555";
    let path = if agent == AgentId::Codex {
        home.path().join(format!(
            "sessions/2026/12/25/rollout-2026-12-25T00-00-00-{id}.jsonl"
        ))
    } else {
        home.path().join(format!("projects/project/{id}.jsonl"))
    };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut session = Session::new(Path::new(CWD), "work/issue-1", agent);
    session.agent_session_id = Some(id.to_owned());
    let mut fixture = Fixture {
        _env: env,
        _claude: claude,
        _codex: codex,
        _grok: grok,
        home,
        session,
        path,
        reader: PmConversationReader::for_sessions(),
    };
    fixture.append(records);
    fixture
}

impl Fixture {
    fn append(&mut self, records: &[Value]) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .unwrap();
        for record in records {
            writeln!(file, "{record}").unwrap();
        }
    }
    fn page(&mut self) -> HomeConversationPage {
        self.reader.read_home_page(&self.session, None)
    }
    fn unfold(&mut self, id: &str, before: Option<&str>) -> Option<SessionWorkPage> {
        self.reader.read_work(&self.session, id, before)
    }
}

fn claude(id: &str, role: &str, content: Value) -> Value {
    json!({"uuid": id, "sessionId": "11111111-2222-4333-8444-555555555555", "cwd": CWD,
        "type": role, "timestamp": format!("2026-12-25T00:00:00Z#{id}"),
        "message": {"role": role, "content": content}})
}
fn call(id: &str, tool: &str, input: Value) -> Value {
    claude(
        &format!("call-{id}"),
        "assistant",
        json!([{"type": "tool_use", "id": id, "name": tool, "input": input}]),
    )
}
fn result(id: &str, output: &str, failed: bool) -> Value {
    claude(
        &format!("result-{id}"),
        "user",
        json!([{"type": "tool_result", "tool_use_id": id, "content": output, "is_error": failed}]),
    )
}
fn codex(payload: Value) -> Value {
    json!({"type": "response_item", "timestamp": "2026-12-25T00:00:00Z", "payload": payload})
}
fn texts(page: &HomeConversationPage) -> Vec<&str> {
    page.latest
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect()
}

#[test]
fn claude_work_is_one_entry_between_the_words_and_unfolds_on_request() {
    let mut fixture = fixture(
        AgentId::ClaudeCode,
        &[
            claude("ask", "user", json!("$gwt-execute #42")),
            claude(
                "plan",
                "assistant",
                json!([{"type": "text", "text": "I look first."}]),
            ),
            call(
                "t1",
                "Bash",
                json!({"command": "cargo test\n--all", "description": "Run all tests"}),
            ),
            result("t1", "1 failed", true),
            call(
                "t2",
                "Edit",
                json!({"file_path": "/work/project/src/lib.rs", "old_string": "a", "new_string": "b"}),
            ),
            result("t2", "ok", false),
            claude(
                "done",
                "assistant",
                json!([{"type": "text", "text": "Fixed."}]),
            ),
            call("t3", "Grep", json!({"pattern": "todo"})),
        ],
    );
    let page = fixture.page();
    assert_eq!(
        texts(&page),
        ["$gwt-execute #42", "I look first.", "Fixed."]
    );
    assert_eq!(
        page.latest.messages[0].author,
        Some(PmConversationAuthor::Gwt)
    );
    assert_eq!(page.work.len(), 2);
    let folded = &page.work[0];
    assert_eq!(
        (
            folded.id.as_str(),
            folded.after.as_deref(),
            folded.steps,
            folded.failed,
            folded.open
        ),
        ("t1", Some("plan"), 2, 1, false)
    );
    assert_eq!(folded.latest.kind, SessionStepKind::Edit);
    assert_eq!(folded.latest.title, "src/lib.rs");
    assert!(page.work[1].open, "the newest step has no result yet");

    let shown = serde_json::to_string(&page).unwrap();
    for hidden in ["1 failed", "old_string", "--all"] {
        assert!(!shown.contains(hidden), "{hidden} is sent only on request");
    }

    let unfolded = fixture.unfold("t1", None).unwrap();
    assert!(!unfolded.has_older);
    assert_eq!(unfolded.steps.len(), 2);
    assert_eq!(unfolded.steps[0].name.title, "Run all tests");
    assert_eq!(unfolded.steps[0].input, "cargo test\n--all");
    assert_eq!(unfolded.steps[0].output, "1 failed");
    assert_eq!(unfolded.steps[0].state, SessionStepState::Failed);
    assert!(unfolded.steps[1].input.contains("new_string: b"));
    assert!(
        fixture.unfold("t2", None).is_none(),
        "only an entry unfolds"
    );
    assert!(fixture.unfold("gone", None).is_none());
}

/// The first line of a call of gwt is only how it is called.
#[test]
fn a_call_of_gwt_is_named_by_what_it_asks() {
    for (command, title) in [
        ("gwtd <<'JSON'\n{\"operation\": \"issue.view\", \"number\": 7}\nJSON\necho {", "gwt: issue view"),
        ("cd /tmp && \"/opt/gwt/bin/gwtd\" <<JSON\n{\n  \"operation\": \"pr.create_draft\"\n}\nJSON", "gwt: pr create draft"),
        ("gwtd <<'JSON'\nnot json\nJSON", "gwtd <<'JSON'"),
        ("cat <<'EOF' > gwtd.md\n{\"operation\": \"x\"}\nEOF", "cat <<'EOF' > gwtd.md"),
        ("cargo test\n--all", "cargo test"),
        ("cargo test; gwtd <<'JSON'\n{\"operation\": \"x\"}\nJSON", "cargo test; gwtd <<'JSON'"),
        ("cd /x/gwtd-work && gwtd <<'JSON'\n{\"operation\": \"issue.view\"}\nJSON", "gwt: issue view"),
    ] {
        assert_eq!(command_title(command, None), title);
    }
    assert_eq!(command_title("ls", Some(" ")), "ls");
}

/// A long task is in a file, and gwt's own first words say so.
#[test]
fn what_gwt_says_first_is_not_said_by_the_person() {
    let task = "Read the complete initial task from the UTF-8 file `/tmp/gwt-1/task.md`, then follow its instructions.";
    let mut fixture = fixture(
        AgentId::ClaudeCode,
        &[
            claude("first", "user", json!(task)),
            claude("later", "user", json!(task)),
        ],
    );
    let authors: Vec<_> = fixture
        .page()
        .latest
        .messages
        .iter()
        .map(|message| message.author)
        .collect();
    assert_eq!(authors, [Some(PmConversationAuthor::Gwt), None]);
}

#[test]
fn a_growing_entry_keeps_its_id_and_reads_only_what_was_added() {
    let mut fixture = fixture(
        AgentId::ClaudeCode,
        &[
            claude("ask", "user", json!("Go")),
            call("t1", "Bash", json!({"command": "ls"})),
        ],
    );
    assert!(fixture.page().work[0].open);
    let read = fixture.reader.processed_bytes;
    let before = std::fs::metadata(&fixture.path).unwrap().len();
    assert_eq!(read, before);
    fixture.append(&[
        result("t1", "a", false),
        call("t2", "Read", json!({"file_path": "/etc/hosts"})),
    ]);
    let page = fixture.page();
    assert_eq!(page.work.len(), 1);
    assert_eq!((page.work[0].id.as_str(), page.work[0].steps), ("t1", 2));
    assert_eq!(page.work[0].latest.title, "/etc/hosts");
    assert_eq!(
        fixture.reader.processed_bytes,
        std::fs::metadata(&fixture.path).unwrap().len(),
        "an earlier record is not read again"
    );
    let steps = fixture.unfold("t1", None).unwrap().steps;
    assert_eq!(
        steps[0].output, "a",
        "a result read later is found at its own place"
    );
}

#[test]
fn an_agent_that_moves_about_and_its_subagents_do_not_hide_the_conversation() {
    let mut elsewhere = claude(
        "inner",
        "assistant",
        json!([{"type": "text", "text": "In a folder."}]),
    );
    elsewhere["cwd"] = json!("/work/project/crates/gwt");
    let mut outside = claude(
        "outer",
        "assistant",
        json!([{"type": "text", "text": "Outside."}]),
    );
    outside["cwd"] = json!("/tmp");
    let mut sidechain = call("s1", "Bash", json!({"command": "secret"}));
    sidechain["isSidechain"] = json!(true);
    let mut copied = claude("copied", "user", json!("From another conversation"));
    copied["sessionId"] = json!("another");
    let mut fixture = fixture(
        AgentId::ClaudeCode,
        &[
            copied,
            claude("ask", "user", json!("Go")),
            call(
                "t1",
                "Task",
                json!({"description": "Look around", "prompt": "…"}),
            ),
            sidechain,
            elsewhere,
            outside,
        ],
    );
    let page = fixture.page();
    assert_eq!(page.latest.availability, PmConversationAvailability::Ready);
    assert_eq!(texts(&page), ["Go", "In a folder.", "Outside."]);
    assert_eq!(page.work.len(), 1);
    assert_eq!(page.work[0].steps, 1);
    assert_eq!(page.work[0].latest.kind, SessionStepKind::Agent);
    assert_eq!(page.work[0].latest.title, "Look around");
}

#[test]
fn a_conversation_of_another_place_stays_closed() {
    let mut foreign = claude("ask", "user", json!("Private"));
    foreign["cwd"] = json!("/work/other");
    let mut fixture = fixture(AgentId::ClaudeCode, &[foreign]);
    let page = fixture.page();
    assert_eq!(
        page.latest.availability,
        PmConversationAvailability::Unavailable
    );
    assert!(page.latest.messages.is_empty() && page.work.is_empty());
    assert!(fixture.unfold("t1", None).is_none());
}

#[test]
fn questions_and_plans_are_words_and_what_the_tool_adds_is_not() {
    let mut answer = result("q1", "User has answered", false);
    answer["toolUseResult"] = json!({
        "questions": [{"question": "Which one?"}, {"question": "And how?"}],
        "answers": {"And how?": "Slowly", "Which one?": "The first"}
    });
    let mut fixture = fixture(
        AgentId::ClaudeCode,
        &[
            claude(
                "c",
                "user",
                json!("<command-name>/review</command-name>\n<command-args>12</command-args>"),
            ),
            claude(
                "o",
                "user",
                json!("<local-command-stdout>done</local-command-stdout>"),
            ),
            claude(
                "r",
                "user",
                json!([{"type": "text", "text": "Hello<system-reminder>internal</system-reminder>"}]),
            ),
            claude("i", "user", json!("[Request interrupted by user]")),
            call(
                "q1",
                "AskUserQuestion",
                json!({"questions": [{"question": "Which one?",
                "options": [{"label": "The first"}, {"label": "The second"}]}]}),
            ),
            answer,
            call("p1", "ExitPlanMode", json!({"plan": "1. Do it"})),
        ],
    );
    let page = fixture.page();
    assert_eq!(
        texts(&page),
        [
            "/review 12",
            "Hello",
            "Which one?\n- The first\n- The second",
            "The first\nSlowly",
            "1. Do it"
        ]
    );
    assert_eq!(page.latest.messages[3].role, PmConversationRole::User);
    assert!(page.work.is_empty());
}

#[test]
fn a_question_stands_open_until_it_has_its_answer() {
    let asked = |id: &str| {
        call(
            id,
            "AskUserQuestion",
            json!({"questions": [{"question": "Which one?", "multiSelect": true,
            "options": [{"label": "The first", "description": "It is fast"}, {"label": "The second"}]}]}),
        )
    };
    let result = json!([{"type": "tool_result", "tool_use_id": "q1", "content": "x"}]);
    let open = |records: &[Value]| fixture(AgentId::ClaudeCode, records).page();
    let page = open(&[asked("q1")]);
    let asking = page.asking.as_ref().expect("the question is open");
    assert_eq!(asking.id, "q1");
    assert_eq!(asking.message_id, page.latest.messages[0].id);
    assert!(asking.questions[0].multiple);
    assert_eq!(asking.questions[0].options[0].description, "It is fast");
    assert_eq!(asking.questions[0].options[1].label, "The second");
    // An answer, a question that was put aside, and a person who went on.
    for later in [
        claude("a", "user", result),
        claude("b", "user", json!("Go on")),
    ] {
        assert!(open(&[asked("q1"), later.clone()]).asking.is_none());
        assert!(open(&[asked("q0"), later, asked("q2")]).asking.is_some());
    }
    assert!(
        open(&[call("p1", "ExitPlanMode", json!({"plan": "1. Do it"}))])
            .asking
            .is_none()
    );
}

#[test]
fn codex_calls_are_named_and_read_like_the_others() {
    let mut fixture = fixture(
        AgentId::Codex,
        &[
            json!({"type": "session_meta", "payload": {"id": "11111111-2222-4333-8444-555555555555", "cwd": CWD}}),
            codex(json!({"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "# AGENTS.md instructions for /work/project\n…"}]})),
            codex(json!({"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "<environment_context>…</environment_context>"},
                {"type": "input_text", "text": "Fix it"}]})),
            codex(json!({"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "<hook_prompt hook_run_id=\"run-1\">Go on.</hook_prompt>"}]})),
            codex(
                json!({"type": "function_call", "name": "shell", "call_id": "c1",
                "arguments": "{\"command\":[\"bash\",\"-lc\",\"cargo test\"]}"}),
            ),
            codex(json!({"type": "function_call_output", "call_id": "c1",
                "output": "{\"output\":\"boom\",\"metadata\":{\"exit_code\":101}}"})),
            codex(
                json!({"type": "function_call", "name": "exec_command", "call_id": "c2",
                "arguments": "{\"cmd\":\"ls\"}"}),
            ),
            codex(json!({"type": "function_call_output", "call_id": "c2",
                "output": "Wall time: 0.1 seconds\nProcess exited with code 0\nOutput:\nExit code: 9"})),
            codex(
                json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "c3",
                "input": "*** Begin Patch\n*** Update File: src/a.rs\n*** Add File: src/b.rs\n*** End Patch"}),
            ),
            codex(
                json!({"type": "custom_tool_call_output", "call_id": "c3", "output": "Exit code: 1\nOutput:\nno"}),
            ),
            codex(
                json!({"type": "web_search_call", "status": "completed", "action": {"type": "search", "query": "rust"}}),
            ),
            codex(
                json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Done"}]}),
            ),
        ],
    );
    let page = fixture.page();
    assert_eq!(page.latest.availability, PmConversationAvailability::Ready);
    assert_eq!(texts(&page), ["Fix it", "Done"]);
    assert_ne!(page.latest.messages[0].id, page.latest.messages[1].id);
    assert_eq!(page.work.len(), 1);
    let work = &page.work[0];
    assert_eq!((work.steps, work.failed, work.open), (4, 2, false));
    assert_eq!(work.after.as_ref(), Some(&page.latest.messages[0].id));
    let id = work.id.clone();
    let steps = fixture.unfold(&id, None).unwrap().steps;
    assert_eq!(
        steps
            .iter()
            .map(|step| (
                step.name.kind,
                step.name.title.as_str(),
                step.state,
                step.input.as_str(),
                step.output.lines().next().unwrap_or_default()
            ))
            .collect::<Vec<_>>(),
        [
            (
                SessionStepKind::Shell,
                "cargo test",
                SessionStepState::Failed,
                "cargo test",
                "boom"
            ),
            (
                SessionStepKind::Shell,
                "ls",
                SessionStepState::Done,
                "ls",
                "Wall time: 0.1 seconds"
            ),
            (
                SessionStepKind::Edit,
                "src/a.rs, src/b.rs",
                SessionStepState::Failed,
                "*** Begin Patch\n*** Update File: src/a.rs\n*** Add File: src/b.rs\n*** End Patch",
                "Exit code: 1"
            ),
            (
                SessionStepKind::Web,
                "rust",
                SessionStepState::Done,
                "rust",
                ""
            ),
        ]
    );
}

#[test]
fn a_page_carries_only_its_own_work_and_long_steps_are_cut() {
    let mut records = vec![
        call("t0", "Bash", json!({"command": "first"})),
        result("t0", "", false),
    ];
    for index in 0..60 {
        records.push(claude(
            &format!("m{index}"),
            "assistant",
            json!([{"type": "text", "text": "word"}]),
        ));
        records.push(call(&format!("w{index}"), "Bash", json!({"command": "x"})));
        records.push(result(&format!("w{index}"), "y", false));
    }
    for index in 0..250 {
        records.push(call(&format!("s{index}"), "Bash", json!({"command": "x"})));
        records.push(result(&format!("s{index}"), &"あ".repeat(10_000), false));
    }
    let mut fixture = fixture(AgentId::ClaudeCode, &records);
    let page = fixture.page();
    assert_eq!(page.latest.messages.len(), 50);
    assert_eq!(
        page.work.len(),
        50,
        "one entry below each message of the page"
    );
    assert_eq!(page.work[0].after.as_deref(), Some("m10"));
    let older = fixture.reader.read_home_page(&fixture.session, Some("m10"));
    assert!(!older.has_older);
    assert_eq!(
        older.work[0].id, "t0",
        "work before the first word comes with the oldest page"
    );
    assert_eq!(older.work[0].after, None);
    assert_eq!(older.work.len(), 61);

    let newest = fixture.unfold("w59", None).unwrap();
    assert_eq!((newest.steps.len(), newest.has_older), (100, true));
    assert_eq!(newest.steps[99].id, "s249");
    assert!(newest.steps[0].output.len() < 9_000);
    assert!(newest.steps[0].output.contains("bytes left out"));
    let first = newest.steps[0].id.clone();
    let earlier = fixture.unfold("w59", Some(&first)).unwrap();
    assert_eq!(earlier.steps[99].id, "s149");
    assert!(earlier.has_older);
}

#[test]
fn a_pm_reader_never_carries_work() {
    let fixture = fixture(
        AgentId::ClaudeCode,
        &[
            claude("ask", "user", json!("Go")),
            call("t1", "Bash", json!({"command": "ls"})),
        ],
    );
    let page = PmConversationReader::default().read_home_page(&fixture.session, None);
    assert_eq!(texts(&page), ["Go"]);
    assert!(serde_json::to_value(&page).unwrap().get("work").is_none());
    assert!(fixture.home.path().exists());
}

fn grok(at: i64, update: Value) -> Value {
    json!({"timestamp": 1_798_156_800 + at, "method": "session/update",
        "params": {"sessionId": "11111111-2222-4333-8444-555555555555", "update": update}})
}
fn grok_words(at: i64, kind: &str, text: &str) -> Value {
    grok(
        at,
        json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}}),
    )
}

fn grok_fixture(records: &[Value]) -> Fixture {
    let mut fixture = fixture(AgentId::GrokBuild, &[]);
    let worktree = fixture.home.path().join("worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    let mut session = Session::new(&worktree, "work/issue-1", AgentId::GrokBuild);
    let id = fixture.session.agent_session_id.clone().unwrap();
    session.agent_session_id = Some(id.clone());
    let store = fixture.home.path().join("sessions/group").join(&id);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(
        store.join("summary.json"),
        json!({"info": {"id": id, "cwd": worktree}}).to_string(),
    )
    .unwrap();
    fixture.session = session;
    fixture.path = store.join("updates.jsonl");
    fixture.append(records);
    fixture
}

#[test]
fn grok_words_come_in_pieces_and_its_work_folds_between_them() {
    let mut fixture = grok_fixture(&[
        grok_words(0, "user_message_chunk", "/gwt-execute #42"),
        grok(1, json!({"sessionUpdate": "hook_execution", "name": "x"})),
        grok_words(2, "agent_thought_chunk", "Private."),
        grok_words(3, "agent_message_chunk", "I look "),
        grok_words(3, "agent_message_chunk", "first."),
        grok(
            4,
            json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run the tests",
                "kind": "execute", "status": "pending", "rawInput": {"command": "cargo test\n--all"}}),
        ),
        grok(
            9,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed",
                "content": [{"type": "content", "content": {"type": "text", "text": "1 failed"}}]}),
        ),
        grok(
            10,
            json!({"sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Edit lib.rs", "kind": "edit",
                "locations": [{"path": "/elsewhere/lib.rs"}]}),
        ),
        // Another conversation in the same store says nothing here.
        json!({"timestamp": 1, "method": "session/update", "params": {"sessionId": "other",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "No."}}}}),
    ]);
    let page = fixture.page();
    assert_eq!(texts(&page), ["/gwt-execute #42", "I look first."]);
    assert_eq!(
        page.latest.messages[0].author,
        Some(PmConversationAuthor::Gwt)
    );
    assert_eq!(
        page.latest.messages[0].timestamp.as_deref(),
        Some("2026-12-25T00:00:00.000Z")
    );
    assert_eq!(page.work.len(), 1);
    let folded = &page.work[0];
    assert_eq!((folded.steps, folded.failed, folded.open), (2, 1, true));
    assert_eq!(folded.latest.title, "/elsewhere/lib.rs");
    let steps = fixture.unfold("t1", None).unwrap().steps;
    assert_eq!(steps[0].name.kind, SessionStepKind::Shell);
    assert_eq!(steps[0].name.title, "cargo test");
    assert_eq!(steps[0].input, "cargo test\n--all");
    assert_eq!(steps[0].output, "1 failed");

    // What is added later goes on from there, also in the middle of a message.
    fixture.append(&[
        grok(
            11,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "completed"}),
        ),
        grok_words(12, "agent_message_chunk", "Fixed "),
    ]);
    assert_eq!(texts(&fixture.page())[2], "Fixed ");
    fixture.append(&[
        grok_words(13, "agent_message_chunk", "it."),
        grok_words(20, "user_message_chunk", "Thanks"),
    ]);
    let page = fixture.page();
    assert_eq!(texts(&page)[2..], ["Fixed it.", "Thanks"]);
    assert!(!page.work[0].open);
}

#[test]
fn a_grok_conversation_of_another_worktree_is_not_shown() {
    let mut fixture = grok_fixture(&[grok_words(0, "agent_message_chunk", "Hello")]);
    assert_eq!(texts(&fixture.page()), ["Hello"]);
    let other = fixture.home.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    fixture.session.worktree_path = other;
    assert_eq!(
        fixture.page().latest.availability,
        PmConversationAvailability::Waiting
    );
    // The PM's own reader leaves Grok Build to its terminal.
    assert_eq!(
        read_for_session(&fixture.session).availability,
        PmConversationAvailability::Unsupported
    );
}
