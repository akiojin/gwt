//! What the chat shows of a PM (pm-conversation-home FR-073), for the records
//! of both tools.
use super::*;
use crate::pm_registry::{
    PM_CYCLE_REPORTING_CLAUSE, PM_GWTD_EXECUTION_WAKE_CLAUSE, PM_STEERING_WAKE_CLAUSE,
    PM_STILL_WAKE_INSTRUCTION,
};
use gwt_core::test_support::ScopedEnvOverride;
use gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE;
use serde_json::{json, Value};

/// One thing that is written into the tool's record.
#[derive(Clone, Copy)]
enum Record<'a> {
    Person(&'a str),
    /// gwt wakes the PM for a round.
    Round,
    /// The PM says it and goes on working.
    Meanwhile(&'a str),
    /// The PM ends its turn with it.
    Ends(&'a str),
    /// The tool itself says that it failed.
    Failed(&'a str),
    /// Words without a mark of the tool.
    Unmarked(&'a str),
    /// The person broke the turn off.
    BrokenOff,
}
use Record::*;

const FAILED_AT: &str = "2026-12-30T12:00:00Z";
const SILENT: Record = Ends(REPORTS_ONLY_RESPONSE);

fn round() -> String {
    format!("{PM_STILL_WAKE_INSTRUCTION} {PM_STEERING_WAKE_CLAUSE} {PM_GWTD_EXECUTION_WAKE_CLAUSE} {PM_CYCLE_REPORTING_CLAUSE}")
}

fn claude(at: usize, record: Record) -> Value {
    let said = |role: &str, text: &str, more: Value| {
        let mut message = json!({"role": role, "content": [{"type": "text", "text": text}]});
        message
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        json!({"type": role, "uuid": at.to_string(), "sessionId": "conversation",
            "cwd": "/work/project", "message": message})
    };
    match record {
        Person(text) => said("user", text, json!({})),
        Round => said("user", &round(), json!({})),
        Meanwhile(text) => said("assistant", text, json!({"stop_reason": "tool_use"})),
        Ends(text) => said("assistant", text, json!({"stop_reason": "end_turn"})),
        Failed(text) => {
            let mut failed = said("assistant", text, json!({"stop_reason": "tool_use"}));
            failed["isApiErrorMessage"] = json!(true);
            failed["timestamp"] = json!(FAILED_AT);
            failed
        }
        Unmarked(text) => said("assistant", text, json!({})),
        BrokenOff => said("user", "[Request interrupted by user]", json!({})),
    }
}

fn codex(at: usize, record: Record) -> Value {
    let said = |role: &str, kind: &str, text: &str, phase: Option<&str>| {
        json!({"type": "response_item", "payload": {"type": "message", "role": role,
            "id": at.to_string(), "phase": phase, "content": [{"type": kind, "text": text}]}})
    };
    match record {
        Person(text) => said("user", "input_text", text, None),
        Round => said("user", "input_text", &round(), None),
        Meanwhile(text) => said("assistant", "output_text", text, Some("commentary")),
        Ends(text) => said("assistant", "output_text", text, Some("final_answer")),
        // Codex 0.167 to 0.173 write it at the end of the turn, and nowhere else.
        Failed(text) => json!({"type": "event_msg", "timestamp": FAILED_AT, "payload": {"type": "task_complete",
            "turn_id": at.to_string(), "last_agent_message": null,
            "error": {"message": text.trim_start_matches("Error: "), "codex_error_info": "other"}}}),
        Unmarked(text) => said("assistant", "output_text", text, None),
        BrokenOff => json!({"type": "event_msg",
            "payload": {"type": "turn_aborted", "reason": "interrupted"}}),
    }
}

struct Chat {
    session: Session,
    reader: PmConversationReader,
    file: PathBuf,
    written: usize,
}

impl Chat {
    fn write(&mut self, records: &[Record]) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.file)
            .unwrap();
        for record in records {
            self.written += 1;
            let line = match self.session.agent_id {
                AgentId::ClaudeCode => claude(self.written, *record),
                _ => codex(self.written, *record),
            };
            writeln!(file, "{line}").unwrap();
        }
    }

    /// The PM's words in the chat of its window and on a page of Home, which
    /// the phone gets too.
    fn pm_says(&mut self) -> Vec<String> {
        let words = |messages: Vec<PmConversationMessage>| -> Vec<String> {
            (messages.into_iter())
                .filter(|message| message.role == PmConversationRole::Assistant)
                .map(|message| message.text)
                .collect()
        };
        let window = words(self.reader.read_chat(&self.session).messages);
        let page = self.reader.read_chat_page(&self.session, None);
        assert_eq!(words(page.latest.messages), window);
        window
    }
}

/// Runs `check` with an empty conversation of each tool.
fn with_each_tool(check: impl Fn(&mut Chat)) {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for agent in [AgentId::ClaudeCode, AgentId::Codex] {
        let home = tempfile::tempdir().unwrap();
        let _claude = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", home.path());
        let _codex = ScopedEnvOverride::set("CODEX_HOME", home.path());
        let (file, head) = if agent == AgentId::ClaudeCode {
            ("projects/project/conversation.jsonl", String::new())
        } else {
            let meta = json!({"type": "session_meta",
                "payload": {"id": "conversation", "cwd": "/work/project"}});
            (
                "sessions/2026/12/31/rollout-2026-12-31T00-00-00-conversation.jsonl",
                format!("{meta}\n"),
            )
        };
        let file = home.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, head).unwrap();
        let mut session = Session::new(Path::new("/work/project"), "pm", agent);
        session.agent_session_id = Some("conversation".to_owned());
        check(&mut Chat {
            session,
            reader: PmConversationReader::default(),
            file,
            written: 0,
        });
    }
}

#[test]
fn the_chat_shows_answers_and_not_what_the_pm_says_while_it_works() {
    const CHOICES: &str = "どちらにしますか？\n1. 今日出す（おすすめ）\n2. 明日まで待つ";
    with_each_tool(|chat| {
        chat.write(&[
            Person("返信先は選べる？"),
            Meanwhile("確認します"),
            Meanwhile("記録と照合します。"),
        ]);
        assert!(chat.pm_says().is_empty(), "it still works");
        chat.write(&[Ends("スマホではまだ返信先を選べません。")]);
        chat.write(&[Round, Meanwhile("変化があるか確認します。"), SILENT]);
        chat.write(&[Round, SILENT]);
        // The same words, where they are the answer.
        chat.write(&[Person("明日、見てくれる？"), Ends("確認します")]);
        chat.write(&[
            Round,
            Meanwhile("照合します。"),
            Ends("配布に失敗しました。確認します。"),
        ]);
        chat.write(&[Round, Meanwhile("問いを用意します。"), Ends(CHOICES)]);
        chat.write(&[Round, Unmarked("I look again."), Failed("Error: 500")]);
        assert_eq!(
            chat.pm_says(),
            [
                "スマホではまだ返信先を選べません。",
                "確認します",
                "配布に失敗しました。確認します。",
                CHOICES,
                "I look again.",
                "Error: 500",
            ],
            "{:?}",
            chat.session.agent_id
        );
        // Whoever looks for what happened still gets everything.
        let all = chat.reader.read_for_session(&chat.session).messages;
        assert!(all.iter().any(|message| message.text == "照合します。"));
    });
}

#[test]
fn eight_rounds_without_news_add_nothing() {
    with_each_tool(|chat| {
        chat.write(&[Person("進み具合は？"), Ends("2件が進んでいます。")]);
        let before = chat.reader.read_chat(&chat.session).messages;
        for _ in 0..8 {
            chat.write(&[Round, Meanwhile("変化があるか確認します。"), SILENT]);
            assert_eq!(chat.reader.read_chat(&chat.session).messages, before);
        }
        assert_eq!(chat.pm_says(), ["2件が進んでいます。"]);
    });
}

#[test]
fn a_turn_without_a_last_answer_shows_nothing_of_it() {
    const WARNING: &str = "配布に失敗しました。やり直しますか？";
    with_each_tool(|chat| {
        chat.write(&[Person("止まっている？"), Meanwhile("止まっています。")]);
        chat.write(&[SILENT]);
        chat.write(&[Person("調べて"), Meanwhile("調べます。"), BrokenOff]);
        chat.write(&[Round, Meanwhile("見回ります。"), SILENT]);
        assert!(chat.pm_says().is_empty());
        // It stays in the record of the work, and a real answer is not lost.
        let all = chat.reader.read_for_session(&chat.session).messages;
        assert!(all.iter().any(|message| message.text == "止まっています。"));
        chat.write(&[Round, Meanwhile("配布を見ます。"), Ends(WARNING)]);
        chat.write(&[Round, SILENT]);
        assert_eq!(chat.pm_says(), [WARNING]);
    });
}

#[test]
fn a_turn_that_failed_without_an_answer_is_no_quiet_round() {
    const LOST: &str = "Error: stream disconnected before completion";
    const WARNING: &str = "The release failed.";
    with_each_tool(|chat| {
        let quiet = [Round, Meanwhile("I look at the release."), SILENT];
        chat.write(&quiet);
        assert!(chat.pm_says().is_empty());
        chat.write(&[Round, Meanwhile("I look at the release."), Failed(LOST)]);
        assert_eq!(chat.pm_says(), [LOST], "{:?}", chat.session.agent_id);
        chat.write(&quiet);
        assert_eq!(chat.pm_says(), [LOST]);
        // It fails before it says a word, and once more in the same way.
        chat.write(&[Person("Is it out?"), Failed(LOST)]);
        // Who looks whether an agent still owes an answer finds that it does.
        if chat.session.agent_id == AgentId::Codex {
            let all = chat.reader.read_for_session(&chat.session).messages;
            assert_eq!(all.last().unwrap().text, "Is it out?");
            let whole = read_whole_for_session(&chat.session).messages;
            assert_eq!(whole.last().unwrap().text, "Is it out?");
            assert!(whole.iter().all(|message| message.text != LOST));
        }
        chat.write(&[Round, Meanwhile("Once more."), Ends(WARNING)]);
        chat.write(&quiet);
        assert_eq!(chat.pm_says(), [LOST, LOST, WARNING]);
    });
}

#[test]
fn a_page_of_the_chat_counts_only_what_it_shows() {
    with_each_tool(|chat| {
        for index in 0..60 {
            let answer = format!("Answer {index}");
            chat.write(&[Round, Meanwhile("Looking."), Ends(&answer)]);
        }
        let page = chat.reader.read_chat_page(&chat.session, None);
        assert_eq!(page.latest.messages.len(), 50);
        assert_eq!(page.latest.messages[0].text, "Answer 10");
        assert!(page.has_older);
        let first = page.latest.messages[0].id.clone();
        let older = chat.reader.read_chat_page(&chat.session, Some(&first));
        assert_eq!(older.older_messages.len(), 10);
        assert_eq!(older.older_messages[0].text, "Answer 0");
        assert!(!older.has_older);
    });
}

/// FR-075, AC-079. gwt shows a limit and its end by itself, and nothing else
/// says why a turn failed otherwise.
#[test]
fn a_refusal_at_a_usage_limit_is_no_message_of_the_pm() {
    // Claude Code 2.1.358 and Codex 0.173. They print a clock without its zone
    // or in one that gwt does not read, so these days are ahead or over in all.
    // The third says where a person raises what can be spent, and nothing else does.
    const CLAUDE: [&str; 3] = [
        "You've hit your weekly limit · resets Dec 31 at 6am (UTC)",
        "You've hit your weekly limit · resets Dec 29 at 6am (UTC)",
        "You've hit your monthly spend limit · raise it at clau.de/usage-credits",
    ];
    const CODEX: [&str; 3] = [
        "Error: You've hit your usage limit. Upgrade to Pro or try again at Dec 31st, 2026 6:00 AM.",
        "Error: You've hit your usage limit. Upgrade to Pro or try again at Dec 29th, 2026 6:00 AM.",
        "Error: You've hit your monthly spend limit.",
    ];
    const OTHERS: [&str; 4] = [
        "Error: API Error: 400 You have reached your specified API usage limits. You will regain access on 2027-01-01 at 00:00 UTC.",
        "Error: Server is temporarily limiting requests (not your usage limit)",
        "Error: Selected model is at capacity. Please try a different model.",
        "Error: Please run /login",
    ];
    with_each_tool(|chat| {
        let is_claude = chat.session.agent_id == AgentId::ClaudeCode;
        let [limit, over, spent] = if is_claude { CLAUDE } else { CODEX };
        chat.write(&[Person("How is it going?"), Meanwhile("I look."), Failed(limit)]);
        assert!(chat.pm_says().is_empty());
        assert_eq!(chat.reader.read_answer_of_the_turn(&chat.session), None);
        // Who takes the work over is told why the one before ended.
        let handed_over = chat.reader.read_for_handover(&chat.session, None);
        assert_eq!(handed_over.latest.messages.last().unwrap().text, limit);
        // gwt gives no notice of a limit that is over when the tool names it.
        chat.write(&[Failed(over), Failed(spent)]);
        chat.write(&OTHERS.map(Failed));
        chat.write(&[Person("What did it say?"), Ends(limit)]);
        let shown: Vec<_> = [over, spent].into_iter().chain(OTHERS).chain([limit]).collect();
        assert_eq!(chat.pm_says(), shown);
    });
}
