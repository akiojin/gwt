//! Hooks of Antigravity CLI.
//!
//! It names its events and tools in its own way, asks before every request to
//! the model instead of once for a prompt, and reads an answer from JSON with
//! exit code 0. This turns its events into gwt's and the answers into its own.

use std::{io::Write, path::Path, path::PathBuf};

use gwt_agent::session::HookCompletionOutcome;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{
    event_dispatcher, hook_origin::HookOrigin, HookError, HookOutput, IntentBoundaryEvent,
};

pub(super) const PROVIDER: &str = "antigravity";

/// What gwt remembers of a session between two of its events.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Turn {
    /// The prompt of the turn that runs, or of the last one.
    prompt: Option<String>,
    /// Why gwt had the turn go on. Its next request is no new prompt.
    held: Option<String>,
    /// What there was no place to say yet.
    waiting: Vec<String>,
}

impl Turn {
    /// The words of a prompt that starts a turn with this request.
    fn takes(&mut self, event: &Value) -> Option<String> {
        let held = self.held.take();
        let said = text(event, "lastUserInput");
        let goes_on = held.is_some_and(|reason| {
            said.as_ref()
                .is_none_or(|said| Some(said) == self.prompt.as_ref() || said.contains(&reason))
        });
        if goes_on {
            return None;
        }
        let begins =
            event["invocationNum"].as_u64() == Some(0) || said.is_some() && said != self.prompt;
        begins.then(|| {
            self.prompt = said.clone();
            said.unwrap_or_default()
        })
    }
}

pub(super) fn dispatch_observed(
    native_event: &str,
    input: &str,
    worktree_root: &Path,
    current_session: Option<&str>,
) -> (
    Result<HookOutput, HookError>,
    Option<super::runtime_state::HookCompletionContext>,
) {
    let event: Value = match serde_json::from_str(input) {
        Ok(event) => event,
        Err(error) => return (Err(error.into()), None),
    };
    // An agent that this one called has a conversation of its own.
    let of_a_helper = helper(&event).is_some();
    if of_a_helper && matches!(native_event, "SessionStart" | "PreInvocation" | "Stop") {
        return (Ok(HookOutput::Silent), None);
    }
    // Another CLI of the same kind can run inside this session.
    let own = !matches!(super::hook_origin::hook_origin(), HookOrigin::Inner(_));
    let path = turn_path(current_session).filter(|_| own);
    let mut turn = path.as_deref().map(load).unwrap_or_default();

    let prompt = (native_event == "PreInvocation").then(|| turn.takes(&event));
    let name = match (native_event, event["terminationReason"].as_str()) {
        ("PreInvocation", _) if prompt == Some(None) => {
            let output = said_before(&mut turn, HookOutput::Silent);
            save(path.as_deref(), &turn);
            return (Ok(output), None);
        }
        ("PreInvocation", _) => "UserPromptSubmit",
        ("Stop", Some("USER_CANCELED")) => "Interrupt",
        ("Stop", Some("ERROR")) => crate::daemon_runtime::TURN_REFUSED_SOURCE_EVENT,
        ("SessionStart" | "PreToolUse" | "PostToolUse" | "Stop", _) => native_event,
        _ => {
            let error = HookError::InvalidEvent(format!("{PROVIDER}:{native_event}"));
            return (Err(error), None);
        }
    };
    let payload = canonical(&event, prompt.flatten()).to_string();
    let (output, completion) =
        event_dispatcher::dispatch_observed(name, &payload, worktree_root, current_session);
    let output = output.map(|output| {
        let output = place(&mut turn, native_event, output);
        save(path.as_deref(), &turn);
        output
    });
    (output, completion)
}

/// Keep what Antigravity has no place for after this event, and add what
/// waited where it has one.
fn place(turn: &mut Turn, native_event: &str, output: HookOutput) -> HookOutput {
    match (native_event, output) {
        ("SessionStart" | "PreInvocation", output) => said_before(turn, output),
        ("Stop", HookOutput::StopBlock { reason }) => {
            turn.held = Some(reason.clone());
            HookOutput::stop_block(reason)
        }
        // It takes words with a tool call only when it refuses the call.
        (_, HookOutput::PreToolUseAdditionalContext(text))
        | ("PreToolUse" | "PostToolUse", HookOutput::SystemMessage(text)) => {
            if !turn.waiting.contains(&text) {
                turn.waiting.push(text);
            }
            HookOutput::Silent
        }
        (_, output) => output,
    }
}

fn said_before(turn: &mut Turn, output: HookOutput) -> HookOutput {
    let mut texts = std::mem::take(&mut turn.waiting);
    match output {
        HookOutput::HookSpecificAdditionalContext { text, .. }
        | HookOutput::SystemMessage(text)
        | HookOutput::StopBlock { reason: text } => texts.push(text),
        _ => {}
    }
    if texts.is_empty() {
        return HookOutput::Silent;
    }
    HookOutput::hook_specific_additional_context(
        IntentBoundaryEvent::UserPromptSubmit,
        texts.join("\n\n"),
    )
}

/// The event in the words that every check of gwt reads.
fn canonical(event: &Value, prompt: Option<String>) -> Value {
    let mut out = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            out.insert(key.to_owned(), value);
        }
    };
    let words = |key: &str| text(event, key).map(Value::String);
    put("provider", Some(PROVIDER.into()));
    put(
        "session_id",
        words("rootConversationId").or(words("conversationId")),
    );
    put("agent_id", helper(event).map(Value::String));
    put("transcript_path", words("transcriptPath"));
    put(
        "cwd",
        words("cwd").or_else(|| Some(event["workspacePaths"].get(0)?.clone())),
    );
    put("prompt", prompt.map(Value::String));
    if let Some(call) = event.get("toolCall").filter(|call| call.is_object()) {
        let (name, input) = canonical_tool(call);
        put("tool_name", Some(name.into()));
        put("tool_input", Some(input));
        put("tool_use_id", text(call, "id").map(Value::String));
    }
    if let Some(continued) = event["continuationActive"].as_bool() {
        put("stop_hook_active", Some(continued.into()));
    }
    if let Some(idle) = event["fullyIdle"].as_bool() {
        let left: &[&str] = if idle { &[] } else { &["still running"] };
        put("background_tasks", Some(json!(left)));
    }
    match event["terminationReason"].as_str() {
        Some("USER_CANCELED") => put("source", Some("user".into())),
        Some("ERROR") => {
            let said = text(event, "error").unwrap_or_default();
            put("error", Some(cause(&said).into()));
            put("last_assistant_message", Some(said.into()));
        }
        _ => {}
    }
    Value::Object(out)
}

/// A tool call under the name and with the operands that the checks look for.
fn canonical_tool(call: &Value) -> (String, Value) {
    let name = text(call, "name").unwrap_or_default();
    let mut input = call.get("args").cloned().unwrap_or_else(|| json!({}));
    let (canonical, operands): (_, &[(&str, &str)]) = match name.as_str() {
        "run_command" => ("Bash", &[("CommandLine", "command")]),
        "read_file" => ("Read", &[("Path", "file_path")]),
        "write_file" => ("Write", &[("Path", "file_path"), ("Content", "content")]),
        "edit_file" => (
            "Edit",
            &[
                ("Path", "file_path"),
                ("Target", "old_string"),
                ("Replacement", "new_string"),
            ],
        ),
        "ask_question" => ("AskUserQuestion", &[]),
        _ => return (name, input),
    };
    if let Some(input) = input.as_object_mut() {
        for (native, key) in operands {
            if let Some(value) = input.remove(*native) {
                input.insert((*key).to_owned(), value);
            }
        }
    }
    (canonical.to_owned(), input)
}

/// The cause of a failed turn, by the names that gwt knows from Claude Code.
/// Antigravity gives the words of Google's API and no name of its own.
fn cause(said: &str) -> &'static str {
    let said = said.to_ascii_uppercase();
    let says = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if says(&["RESOURCE_EXHAUSTED", "429", "QUOTA"]) {
        "rate_limit"
    } else if says(&["UNAUTHENTICATED", "401"]) {
        "authentication_failed"
    } else if says(&["UNAVAILABLE", "INTERNAL", "500", "503"]) {
        "server_error"
    } else {
        "unknown"
    }
}

/// Write the answer to `native_event` in Antigravity's own form.
pub(super) fn write_answer(
    output: &HookOutput,
    writer: &mut dyn Write,
) -> Result<HookCompletionOutcome, HookError> {
    let (answer, outcome) = match output {
        HookOutput::PreToolUsePermission { deny_reason, .. } => (
            json!({ "decision": "deny", "reason": deny_reason }),
            HookCompletionOutcome::Blocked,
        ),
        HookOutput::StopBlock { reason } => (
            json!({ "decision": "continue", "reason": reason }),
            HookCompletionOutcome::Blocked,
        ),
        HookOutput::HookSpecificAdditionalContext { text, .. } => (
            json!({ "injectSteps": [{ "systemMessage": { "systemMessage": text } }] }),
            HookCompletionOutcome::Normal,
        ),
        _ => (json!({}), HookCompletionOutcome::Normal),
    };
    serde_json::to_writer(&mut *writer, &answer)?;
    writer.write_all(b"\n")?;
    Ok(outcome)
}

/// [`super::block_bash_policy::refusal_after_a_failed_check`] for this event.
pub(super) fn refusal_after_a_failed_check(native_event: &str, input: &str) -> Option<HookOutput> {
    let event: Value = serde_json::from_str(input).ok()?;
    (native_event == "PreToolUse").then_some(())?;
    super::block_bash_policy::refusal_after_a_failed_check(&canonical(&event, None).to_string())
}

fn helper(event: &Value) -> Option<String> {
    let own = text(event, "conversationId")?;
    (own != text(event, "rootConversationId")?).then_some(own)
}

fn text(value: &Value, key: &str) -> Option<String> {
    let text = value.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn turn_path(session: Option<&str>) -> Option<PathBuf> {
    turn_path_in(&gwt_core::paths::gwt_sessions_dir(), session?)
}

fn turn_path_in(sessions_dir: &Path, session: &str) -> Option<PathBuf> {
    gwt_agent::validate_session_id_path_component(session).ok()?;
    Some(sessions_dir.join(format!("{session}.antigravity.json")))
}

/// Drop what is kept of the turn together with the Session record.
pub fn forget(sessions_dir: &Path, session: &str) -> std::io::Result<()> {
    match turn_path_in(sessions_dir, session).map(std::fs::remove_file) {
        Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn load(path: &Path) -> Turn {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(path: Option<&Path>, turn: &Turn) {
    let Some(path) = path.filter(|path| load(path) != *turn) else {
        return;
    };
    let written = serde_json::to_string(turn)
        .map_err(|error| error.to_string())
        .and_then(|text| {
            gwt_config::atomic::write_atomic(path, &text).map_err(|error| error.to_string())
        });
    if let Err(error) = written {
        tracing::warn!(%error, "what waits for the next request of Antigravity was lost");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(output: HookOutput) -> Value {
        let mut bytes = Vec::new();
        write_answer(&output, &mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn its_tools_reach_the_checks_under_the_names_they_know() {
        for (name, args, canonical_name, key, value) in [
            (
                "run_command",
                json!({"CommandLine": "ls"}),
                "Bash",
                "command",
                "ls",
            ),
            ("read_file", json!({"Path": "a"}), "Read", "file_path", "a"),
            (
                "write_file",
                json!({"Path": "a", "Content": "b"}),
                "Write",
                "content",
                "b",
            ),
            (
                "edit_file",
                json!({"Path": "a", "Target": "b", "Replacement": "c"}),
                "Edit",
                "new_string",
                "c",
            ),
            (
                "ask_question",
                json!({"question": "?"}),
                "AskUserQuestion",
                "question",
                "?",
            ),
            ("search_web", json!({"q": "x"}), "search_web", "q", "x"),
        ] {
            let event = json!({"toolCall": {"id": "7", "name": name, "args": args}});
            let event = canonical(&event, None);
            assert_eq!(event["tool_name"], canonical_name);
            assert_eq!(event["tool_input"][key], value, "{name}");
            assert_eq!(event["tool_use_id"], "7");
        }
    }

    #[test]
    fn a_prompt_begins_one_turn_however_many_requests_it_takes() {
        let ask = |number: u64, said: &str| json!({"invocationNum": number, "lastUserInput": said});
        let mut turn = Turn::default();
        assert_eq!(turn.takes(&ask(0, "one")).as_deref(), Some("one"));
        assert_eq!(turn.takes(&ask(1, "one")), None);
        // The person types while the agent works.
        assert_eq!(turn.takes(&ask(2, "two")).as_deref(), Some("two"));
        assert_eq!(turn.takes(&ask(0, "two")).as_deref(), Some("two"));

        for again in ["two", "Hook: settle this first"] {
            turn.held = Some("settle this first".into());
            assert_eq!(turn.takes(&ask(0, again)), None, "{again}");
        }
        turn.held = Some("settle this first".into());
        assert_eq!(turn.takes(&ask(0, "three")).as_deref(), Some("three"));
    }

    #[test]
    fn an_answer_has_the_form_that_antigravity_reads() {
        let denied = HookOutput::pre_tool_use_permission("no", "");
        assert_eq!(answer(denied), json!({"decision": "deny", "reason": "no"}));
        let mut turn = Turn::default();
        let held = place(&mut turn, "Stop", HookOutput::stop_block("go on"));
        assert_eq!(
            answer(held),
            json!({"decision": "continue", "reason": "go on"})
        );
        assert_eq!(turn.held.as_deref(), Some("go on"));
        assert_eq!(answer(HookOutput::Silent), json!({}));
    }

    #[test]
    fn what_has_no_place_with_a_tool_call_comes_with_the_next_request() {
        let mut turn = Turn::default();
        for _ in 0..2 {
            let output = place(
                &mut turn,
                "PreToolUse",
                HookOutput::pre_tool_use_context("fetch"),
            );
            assert_eq!(output, HookOutput::Silent);
        }
        let output = said_before(&mut turn, HookOutput::Silent);
        assert_eq!(
            answer(output),
            json!({"injectSteps": [{"systemMessage": {"systemMessage": "fetch"}}]})
        );
        assert_eq!(
            said_before(&mut turn, HookOutput::Silent),
            HookOutput::Silent
        );
    }

    #[test]
    fn a_failed_turn_names_its_cause() {
        for (said, named) in [
            (
                "RESOURCE_EXHAUSTED (code 429): no capacity left",
                "rate_limit",
            ),
            ("UNAUTHENTICATED: sign in again", "authentication_failed"),
            ("The service is currently UNAVAILABLE", "server_error"),
            ("something else", "unknown"),
        ] {
            let event = json!({"terminationReason": "ERROR", "error": said});
            let event = canonical(&event, None);
            assert_eq!(event["error"], named);
            assert_eq!(event["last_assistant_message"], said);
        }
    }

    #[test]
    fn a_helper_is_named_and_shares_the_session() {
        let event = json!({"conversationId": "b", "rootConversationId": "a"});
        let event = canonical(&event, None);
        assert_eq!(
            (&event["session_id"], &event["agent_id"]),
            (&json!("a"), &json!("b"))
        );
        assert!(helper(&json!({"conversationId": "a", "rootConversationId": "a"})).is_none());
    }
}
