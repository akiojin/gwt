//! Provider-owned hook adapters for non-Claude/Codex agents.
//!
//! OpenCode, OpenClaw, and Hermes expose different native hook names and
//! payload shapes. This adapter normalizes those native events into gwt's
//! canonical hook vocabulary, delegates to the existing event dispatcher, and
//! turns the answer into something the provider acts on.
//!
//! None of the three takes context when a session starts. What gwt has to say
//! there waits for the session's first prompt.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::{
    event_dispatcher, hook_origin::HookOrigin, HookError, HookOutput, IntentBoundaryEvent,
};

/// How the plugin for Hermes Agent begins a turn that gwt asked for.
const HERMES_CONTINUATION: &str = "[gwt] ";

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedProviderEvent {
    pub event: String,
    pub payload: Value,
}

pub fn handle_with_input(
    provider: &str,
    native_event: &str,
    input: &str,
    worktree_root: &Path,
    current_session: Option<&str>,
) -> Result<HookOutput, HookError> {
    dispatch_observed(
        provider,
        native_event,
        input,
        worktree_root,
        current_session,
    )
    .0
}

pub(crate) fn dispatch_observed(
    provider: &str,
    native_event: &str,
    input: &str,
    worktree_root: &Path,
    current_session: Option<&str>,
) -> (
    Result<HookOutput, HookError>,
    Option<super::runtime_state::HookCompletionContext>,
) {
    let normalized = normalize_provider_payload(provider, native_event, input)
        .and_then(|normalized| Ok((serde_json::to_string(&normalized.payload)?, normalized)));
    let (payload, normalized) = match normalized {
        Ok(normalized) => normalized,
        Err(error) => return (Err(error), None),
    };
    if is_no_news(native_event, &normalized.payload) {
        return (Ok(HookOutput::Silent), None);
    }
    if !matches!(super::hook_origin::hook_origin(), HookOrigin::Inner(_)) {
        keep_turn(&normalized, current_session);
    }
    let (output, completion) = event_dispatcher::dispatch_observed(
        &normalized.event,
        &payload,
        worktree_root,
        current_session,
    );
    let output =
        output.map(|output| native_output(provider, native_event, current_session, output));
    (output, completion)
}

/// Whether the tool can still go on with the turn this Stop reports.
///
/// OpenClaw and Hermes Agent report a turn that failed or was stopped with an
/// event of its own and ignore the answer. A turn the user stopped is left
/// alone by all three plugins.
pub(super) fn stop_can_be_held(input: &str) -> bool {
    let Ok(payload) = serde_json::from_str::<Value>(input) else {
        return true;
    };
    let interrupted = [&["interrupted"][..], &["extra", "interrupted"]]
        .into_iter()
        .any(|path| value_at(&payload, path).and_then(Value::as_bool) == Some(true));
    let over = matches!(
        payload.get("native_event").and_then(Value::as_str),
        Some("agent_end" | "session_end" | "on_session_end")
    );
    !interrupted && !over
}

/// gwt cannot read these tools' own stores, so the PM's conversation on Home
/// comes from here.
fn keep_turn(event: &NormalizedProviderEvent, session: Option<&str>) {
    let (role, key) = match event.event.as_str() {
        "UserPromptSubmit" => (crate::pm_conversation::PmConversationRole::User, "prompt"),
        "Stop" => (
            crate::pm_conversation::PmConversationRole::Assistant,
            "last_assistant_message",
        ),
        _ => return,
    };
    let text = |key: &str| event.payload.get(key).and_then(Value::as_str);
    let (Some(session), Some(conversation), Some(words)) = (session, text("session_id"), text(key))
    else {
        return;
    };
    if let Err(error) = crate::pm_conversation::recorded::keep(session, conversation, role, words) {
        tracing::warn!(%error, "a turn is missing from the PM conversation on Home");
    }
}

/// Hermes Agent runs the hooks of the agents it delegates to in the same way
/// as its own, and ends every turn with `on_session_end`, although
/// `post_llm_call` already reported a turn with an answer.
fn is_no_news(native_event: &str, payload: &Value) -> bool {
    let extra = |key: &str| value_at(payload, &["extra", key]);
    let flag = |key: &str| extra(key).and_then(Value::as_bool);
    let native_event = native_event.trim();
    if matches!(
        native_event,
        "on_session_start" | "pre_llm_call" | "post_llm_call" | "on_session_end"
    ) && extra("platform").and_then(Value::as_str) == Some("subagent")
    {
        return true;
    }
    // The plugin marks the turn it starts when gwt keeps the last one open.
    if native_event == "pre_llm_call"
        && prompt(payload).is_some_and(|text| text.starts_with(HERMES_CONTINUATION))
    {
        return true;
    }
    native_event == "on_session_end"
        && flag("completed") == Some(true)
        && flag("interrupted") != Some(true)
}

/// Shape an answer for the provider, and keep what it has no place for.
fn native_output(
    provider: &str,
    native_event: &str,
    current_session: Option<&str>,
    output: HookOutput,
) -> HookOutput {
    let hermes = ProviderKind::parse(provider) == Some(ProviderKind::Hermes);
    let takes_context = matches!(
        native_event.trim(),
        "pre_llm_call" | "before_prompt_build" | "chat.message"
    );
    if takes_context {
        let mut texts: Vec<String> = take_waiting_context(current_session).into_iter().collect();
        return match output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => {
                texts.push(text);
                prompt_context(hermes, texts)
            }
            HookOutput::Silent => prompt_context(hermes, texts),
            other => {
                keep_for_next_prompt(current_session, &texts.join("\n\n"));
                other
            }
        };
    }
    match output {
        HookOutput::HookSpecificAdditionalContext {
            event: IntentBoundaryEvent::SessionStart,
            text,
        } => {
            keep_for_next_prompt(current_session, &text);
            HookOutput::Silent
        }
        // Hermes Agent reads `{"decision":"block","reason":…}` for a tool.
        HookOutput::PreToolUsePermission { deny_reason, .. } if hermes => {
            HookOutput::stop_block(deny_reason)
        }
        other => other,
    }
}

fn prompt_context(hermes: bool, texts: Vec<String>) -> HookOutput {
    let text = texts.join("\n\n");
    match (text.is_empty(), hermes) {
        (true, _) => HookOutput::Silent,
        (false, true) => HookOutput::HermesContext(text),
        (false, false) => HookOutput::hook_specific_additional_context(
            IntentBoundaryEvent::UserPromptSubmit,
            text,
        ),
    }
}

fn waiting_context_path(session: Option<&str>) -> Option<PathBuf> {
    let session = session?;
    gwt_agent::validate_session_id_path_component(session).ok()?;
    Some(gwt_core::paths::gwt_sessions_dir().join(format!("{session}.next-prompt-context")))
}

fn take_waiting_context(session: Option<&str>) -> Option<String> {
    let path = waiting_context_path(session)?;
    let text = std::fs::read_to_string(&path).ok()?;
    if let Err(error) = std::fs::remove_file(&path) {
        tracing::warn!(%error, "context for a prompt may be given twice");
    }
    Some(text).filter(|text| !text.trim().is_empty())
}

fn keep_for_next_prompt(session: Option<&str>, text: &str) {
    let Some(path) = waiting_context_path(session).filter(|_| !text.trim().is_empty()) else {
        return;
    };
    let earlier = std::fs::read_to_string(&path).unwrap_or_default();
    let text = if earlier.contains(text) {
        earlier
    } else if earlier.is_empty() {
        text.to_owned()
    } else {
        format!("{earlier}\n\n{text}")
    };
    if let Err(error) = gwt_config::atomic::write_atomic(&path, &text) {
        tracing::warn!(%error, "context for the next prompt was lost");
    }
}

/// [`super::block_bash_policy::refusal_after_a_failed_check`] in the form the provider reads.
pub(super) fn refusal_after_a_failed_check(
    provider: &str,
    native_event: &str,
    input: &str,
) -> Option<HookOutput> {
    let normalized = normalize_provider_payload(provider, native_event, input).ok()?;
    if normalized.event != "PreToolUse" {
        return None;
    }
    let refusal =
        super::block_bash_policy::refusal_after_a_failed_check(&normalized.payload.to_string())?;
    Some(match refusal {
        HookOutput::PreToolUsePermission { deny_reason, .. }
            if ProviderKind::parse(provider) == Some(ProviderKind::Hermes) =>
        {
            HookOutput::stop_block(deny_reason)
        }
        refusal => refusal,
    })
}

pub fn normalize_provider_payload(
    provider: &str,
    native_event: &str,
    input: &str,
) -> Result<NormalizedProviderEvent, HookError> {
    let provider_kind = ProviderKind::parse(provider)
        .ok_or_else(|| HookError::InvalidEvent(format!("{provider}:{native_event}")))?;
    let event = provider_kind
        .canonical_event(native_event)
        .ok_or_else(|| HookError::InvalidEvent(format!("{provider}:{native_event}")))?;
    let raw = parse_input(input)?;
    let mut payload = normalize_payload(provider_kind, native_event, raw);
    if let Some(payload) = payload.as_object_mut() {
        canonicalize_tool(provider_kind, payload);
    }

    Ok(NormalizedProviderEvent {
        event: event.to_string(),
        payload,
    })
}

/// Rename a provider's shell and file tools to the names every gwt policy
/// matches on, so that one set of rules covers all agents. The native name
/// stays readable as `native_tool_name`. Other tools keep their name.
fn canonicalize_tool(provider: ProviderKind, out: &mut Map<String, Value>) {
    let Some(native) = out.get("tool_name").and_then(Value::as_str) else {
        return;
    };
    let native = native.to_string();
    let input = out.get("tool_input").and_then(Value::as_object);
    let patches_many_files = input.is_some_and(|input| {
        ["patch", "patchText", "input"]
            .iter()
            .any(|key| input.get(*key).is_some_and(Value::is_string))
    });
    let canonical = match (provider, native.to_ascii_lowercase().as_str()) {
        (ProviderKind::Hermes, "terminal")
        | (ProviderKind::OpenClaw, "exec")
        | (_, "bash" | "shell") => "Bash",
        (_, "write" | "write_file") => "Write",
        (_, "edit") => "Edit",
        (_, "multiedit") => "MultiEdit",
        // Hermes `patch` either replaces text in one file or applies a patch
        // document; the document form is what `apply_patch` means elsewhere.
        (_, "patch") if !patches_many_files => "Edit",
        (_, "patch" | "apply_patch") => "apply_patch",
        (_, "read" | "read_file") => "Read",
        (_, "grep" | "search_files") => "Grep",
        (_, "glob") => "Glob",
        _ => return,
    };
    if canonical != native {
        insert_string_if_missing(out, "native_tool_name", Some(&native));
        out.insert(
            "tool_name".to_string(),
            Value::String(canonical.to_string()),
        );
    }
    let Some(input) = out.get_mut("tool_input").and_then(Value::as_object_mut) else {
        return;
    };
    for (key, aliases) in [
        ("file_path", &["filePath", "path"][..]),
        ("patch", &["patchText"][..]),
    ] {
        if !input.contains_key(key) {
            if let Some(value) = aliases.iter().find_map(|alias| input.get(*alias)).cloned() {
                input.insert(key.to_string(), value);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderKind {
    OpenCode,
    OpenClaw,
    Hermes,
}

impl ProviderKind {
    fn parse(provider: &str) -> Option<Self> {
        match provider.trim().to_ascii_lowercase().as_str() {
            "opencode" => Some(Self::OpenCode),
            "openclaw" => Some(Self::OpenClaw),
            "hermes" => Some(Self::Hermes),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::OpenCode => "opencode",
            Self::OpenClaw => "openclaw",
            Self::Hermes => "hermes",
        }
    }

    fn canonical_event(self, native_event: &str) -> Option<&'static str> {
        match (self, native_event.trim()) {
            (Self::OpenCode, "session.created") => Some("SessionStart"),
            (Self::OpenCode, "session.compacted") => Some("SessionStart"),
            (Self::OpenCode, "chat.message") => Some("UserPromptSubmit"),
            (Self::OpenCode, "tool.execute.before") => Some("PreToolUse"),
            (Self::OpenCode, "tool.execute.after") => Some("PostToolUse"),
            (Self::OpenCode, "session.idle") => Some("Stop"),
            (Self::OpenClaw, "session_start") => Some("SessionStart"),
            (Self::OpenClaw, "before_prompt_build") => Some("UserPromptSubmit"),
            (Self::OpenClaw, "before_tool_call") => Some("PreToolUse"),
            (Self::OpenClaw, "after_tool_call") => Some("PostToolUse"),
            (Self::OpenClaw, "before_agent_finalize" | "agent_end" | "session_end") => Some("Stop"),
            (Self::Hermes, "on_session_start") => Some("SessionStart"),
            (Self::Hermes, "pre_llm_call") => Some("UserPromptSubmit"),
            (Self::Hermes, "pre_tool_call") => Some("PreToolUse"),
            (Self::Hermes, "post_tool_call") => Some("PostToolUse"),
            (Self::Hermes, "post_llm_call" | "on_session_end") => Some("Stop"),
            _ => None,
        }
    }
}

fn parse_input(input: &str) -> Result<Value, HookError> {
    if input.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    Ok(serde_json::from_str(input)?)
}

fn normalize_payload(provider: ProviderKind, native_event: &str, raw: Value) -> Value {
    let mut out = raw.as_object().cloned().unwrap_or_else(|| {
        let mut map = Map::new();
        map.insert("raw".to_string(), raw.clone());
        map
    });

    insert_string_if_missing(&mut out, "provider", Some(provider.as_str()));
    insert_string_if_missing(&mut out, "native_event", Some(native_event));
    insert_string_if_missing(&mut out, "tool_name", tool_name(provider, &raw).as_deref());
    insert_value_if_missing(&mut out, "tool_input", tool_input(provider, &raw));
    insert_string_if_missing(
        &mut out,
        "session_id",
        session_id(provider, &raw).as_deref(),
    );
    insert_string_if_missing(&mut out, "cwd", cwd(provider, &raw).as_deref());
    insert_string_if_missing(
        &mut out,
        "transcript_path",
        string_at_any(&raw, &[&["transcript_path"], &["transcriptPath"]]).as_deref(),
    );
    insert_string_if_missing(&mut out, "prompt", prompt(&raw).as_deref());
    insert_string_if_missing(
        &mut out,
        "last_assistant_message",
        string_at_any(&raw, &[&["extra", "assistant_response"]]).as_deref(),
    );
    if native_event.trim() == "session.compacted" {
        insert_string_if_missing(&mut out, "source", Some("compact"));
    }

    Value::Object(out)
}

/// The words of the prompt. Hermes Agent hands over text, or a list of parts
/// when something is attached.
fn prompt(raw: &Value) -> Option<String> {
    let message = value_at(raw, &["extra", "user_message"])?;
    let text = match message {
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.as_str()?.to_owned(),
    };
    Some(text).filter(|text| !text.trim().is_empty())
}

fn insert_string_if_missing(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if map.contains_key(key) {
        return;
    }
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    map.insert(key.to_string(), Value::String(value.to_string()));
}

fn insert_value_if_missing(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if map.contains_key(key) {
        return;
    }
    if let Some(value) = value {
        map.insert(key.to_string(), value);
    }
}

fn tool_name(provider: ProviderKind, raw: &Value) -> Option<String> {
    match provider {
        ProviderKind::OpenCode => string_at_any(
            raw,
            &[
                &["tool_name"],
                &["toolName"],
                &["tool", "name"],
                &["name"],
                &["input", "tool"],
                &["input", "toolName"],
                &["output", "tool"],
                &["output", "toolName"],
            ],
        ),
        ProviderKind::OpenClaw => string_at_any(
            raw,
            &[
                &["tool_name"],
                &["toolName"],
                &["tool", "name"],
                &["event", "toolName"],
                &["event", "tool_name"],
            ],
        ),
        ProviderKind::Hermes => string_at_any(
            raw,
            &[
                &["tool_name"],
                &["toolName"],
                &["tool", "name"],
                &["name"],
                &["tool"],
            ],
        ),
    }
}

fn tool_input(provider: ProviderKind, raw: &Value) -> Option<Value> {
    match provider {
        ProviderKind::OpenCode => value_at_any(
            raw,
            &[
                &["tool_input"],
                &["toolInput"],
                &["output", "args"],
                &["input", "args"],
                &["output", "params"],
                &["input", "params"],
                &["output", "input"],
                &["input", "input"],
                &["args"],
                &["arguments"],
                &["params"],
                &["tool", "input"],
                &["tool", "args"],
                &["tool", "arguments"],
                &["tool", "params"],
            ],
        ),
        ProviderKind::OpenClaw => value_at_any(
            raw,
            &[
                &["tool_input"],
                &["toolInput"],
                &["event", "params"],
                &["event", "args"],
                &["event", "toolInput"],
                &["event", "tool_input"],
                &["params"],
                &["args"],
                &["tool", "input"],
            ],
        ),
        ProviderKind::Hermes => value_at_any(
            raw,
            &[
                &["tool_input"],
                &["toolInput"],
                &["input"],
                &["args"],
                &["arguments"],
                &["params"],
                &["tool", "input"],
                &["tool", "args"],
                &["tool", "arguments"],
                &["tool", "params"],
            ],
        ),
    }
    .cloned()
}

fn session_id(provider: ProviderKind, raw: &Value) -> Option<String> {
    match provider {
        ProviderKind::OpenCode => string_at_any(
            raw,
            &[
                &["session_id"],
                &["sessionId"],
                &["sessionID"],
                &["session", "id"],
                &["session", "session_id"],
                &["input", "sessionID"],
                &["input", "sessionId"],
                &["input", "session_id"],
                &["context", "sessionID"],
                &["context", "sessionId"],
            ],
        ),
        ProviderKind::OpenClaw => string_at_any(
            raw,
            &[
                &["session_id"],
                &["sessionId"],
                &["sessionID"],
                &["session", "id"],
                &["event", "sessionId"],
                &["event", "session_id"],
                &["ctx", "sessionId"],
                &["ctx", "sessionKey"],
            ],
        ),
        ProviderKind::Hermes => string_at_any(
            raw,
            &[
                &["session_id"],
                &["sessionId"],
                &["sessionID"],
                &["session", "id"],
                &["session", "session_id"],
                &["ctx", "sessionId"],
                &["context", "sessionId"],
            ],
        ),
    }
}

fn cwd(provider: ProviderKind, raw: &Value) -> Option<String> {
    match provider {
        ProviderKind::OpenCode => string_at_any(
            raw,
            &[
                &["cwd"],
                &["working_directory"],
                &["workingDirectory"],
                &["directory"],
                &["input", "cwd"],
                &["context", "directory"],
                &["context", "worktree"],
                &["context", "project", "root"],
            ],
        ),
        ProviderKind::OpenClaw => string_at_any(
            raw,
            &[
                &["cwd"],
                &["working_directory"],
                &["workingDirectory"],
                &["directory"],
                &["event", "cwd"],
                &["ctx", "cwd"],
                &["ctx", "workspaceRoot"],
            ],
        ),
        ProviderKind::Hermes => string_at_any(
            raw,
            &[
                &["cwd"],
                &["working_directory"],
                &["workingDirectory"],
                &["directory"],
                &["project", "root"],
                &["workspace", "root"],
                &["session", "cwd"],
            ],
        ),
    }
}

fn string_at_any(raw: &Value, paths: &[&[&str]]) -> Option<String> {
    paths
        .iter()
        .find_map(|path| value_at(raw, path))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn value_at_any<'a>(raw: &'a Value, paths: &[&[&str]]) -> Option<&'a Value> {
    paths.iter().find_map(|path| value_at(raw, path))
}

fn value_at<'a>(raw: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = raw;
    for key in path {
        current = current.as_object()?.get(*key)?;
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every native spelling of a shell or file tool must reach the policies
    // under the name they match on, with the operand where they read it.
    #[test]
    fn native_tool_names_and_operands_become_canonical() {
        for (provider, event, native, input, canonical, key, value) in [
            (
                "hermes",
                "pre_tool_call",
                "terminal",
                r#"{"command":"ls"}"#,
                "Bash",
                "command",
                "ls",
            ),
            (
                "opencode",
                "tool.execute.before",
                "bash",
                r#"{"command":"ls"}"#,
                "Bash",
                "command",
                "ls",
            ),
            (
                "opencode",
                "tool.execute.before",
                "shell",
                r#"{"command":"ls"}"#,
                "Bash",
                "command",
                "ls",
            ),
            (
                "openclaw",
                "before_tool_call",
                "exec",
                r#"{"command":"ls"}"#,
                "Bash",
                "command",
                "ls",
            ),
            (
                "hermes",
                "pre_tool_call",
                "write_file",
                r#"{"path":"a"}"#,
                "Write",
                "file_path",
                "a",
            ),
            (
                "hermes",
                "pre_tool_call",
                "patch",
                r#"{"mode":"replace","path":"a"}"#,
                "Edit",
                "file_path",
                "a",
            ),
            (
                "hermes",
                "pre_tool_call",
                "patch",
                r#"{"mode":"patch","patch":"p"}"#,
                "apply_patch",
                "patch",
                "p",
            ),
            (
                "opencode",
                "tool.execute.before",
                "edit",
                r#"{"filePath":"a"}"#,
                "Edit",
                "file_path",
                "a",
            ),
            (
                "opencode",
                "tool.execute.before",
                "apply_patch",
                r#"{"patchText":"p"}"#,
                "apply_patch",
                "patch",
                "p",
            ),
            (
                "openclaw",
                "before_tool_call",
                "apply_patch",
                r#"{"input":"p"}"#,
                "apply_patch",
                "input",
                "p",
            ),
            (
                "openclaw",
                "before_tool_call",
                "read",
                r#"{"path":"a"}"#,
                "Read",
                "file_path",
                "a",
            ),
        ] {
            let raw = format!(r#"{{"tool_name":"{native}","tool_input":{input}}}"#);
            let payload = normalize_provider_payload(provider, event, &raw)
                .unwrap()
                .payload;
            assert_eq!(payload["tool_name"], canonical, "{provider}:{native}");
            assert_eq!(payload["tool_input"][key], value, "{provider}:{native}");
        }
        let other = normalize_provider_payload(
            "hermes",
            "pre_tool_call",
            r#"{"tool_name":"web_search","tool_input":{"path":"a"}}"#,
        )
        .unwrap()
        .payload;
        assert_eq!(other["tool_name"], "web_search");
        assert!(other["tool_input"].get("file_path").is_none());
    }

    #[test]
    fn a_turn_that_is_over_cannot_be_held() {
        for (provider, native, raw, held) in [
            ("opencode", "session.idle", serde_json::json!({}), true),
            (
                "opencode",
                "session.idle",
                serde_json::json!({ "interrupted": true }),
                false,
            ),
            (
                "openclaw",
                "before_agent_finalize",
                serde_json::json!({}),
                true,
            ),
            ("openclaw", "agent_end", serde_json::json!({}), false),
            ("openclaw", "session_end", serde_json::json!({}), false),
            ("hermes", "post_llm_call", serde_json::json!({}), true),
            (
                "hermes",
                "post_llm_call",
                serde_json::json!({ "extra": { "interrupted": true } }),
                false,
            ),
            ("hermes", "on_session_end", serde_json::json!({}), false),
        ] {
            let event = normalize_provider_payload(provider, native, &raw.to_string()).unwrap();
            assert_eq!(
                stop_can_be_held(&event.payload.to_string()),
                held,
                "{provider} {native} {raw}"
            );
        }
        // Claude Code and Codex name no native event.
        assert!(stop_can_be_held(r#"{"hook_event_name":"Stop"}"#));
    }

    #[test]
    fn opencode_native_payload_shape_promotes_tool_and_workspace_fields() {
        let normalized = normalize_provider_payload(
            "opencode",
            "tool.execute.before",
            r#"{
              "input": {
                "tool": "Bash",
                "args": { "command": "pwd" },
                "sessionID": "oc-1"
              },
              "context": {
                "directory": "/repo"
              }
            }"#,
        )
        .expect("normalize opencode native-like payload");

        assert_eq!(normalized.event, "PreToolUse");
        assert_eq!(normalized.payload["tool_name"], "Bash");
        assert_eq!(normalized.payload["tool_input"]["command"], "pwd");
        assert_eq!(normalized.payload["session_id"], "oc-1");
        assert_eq!(normalized.payload["cwd"], "/repo");
    }

    #[test]
    fn openclaw_native_payload_shape_promotes_event_and_context_fields() {
        let normalized = normalize_provider_payload(
            "openclaw",
            "before_tool_call",
            r#"{
              "event": {
                "toolName": "Bash",
                "params": { "command": "git status" },
                "sessionId": "claw-1"
              },
              "ctx": {
                "workspaceRoot": "/repo"
              }
            }"#,
        )
        .expect("normalize openclaw native-like payload");

        assert_eq!(normalized.event, "PreToolUse");
        assert_eq!(normalized.payload["tool_name"], "Bash");
        assert_eq!(normalized.payload["tool_input"]["command"], "git status");
        assert_eq!(normalized.payload["session_id"], "claw-1");
        assert_eq!(normalized.payload["cwd"], "/repo");
    }

    fn output(provider: &str, native_event: &str, output: HookOutput) -> Value {
        let mut text = Vec::new();
        native_output(provider, native_event, Some("seat"), output)
            .serialize_to(&mut text)
            .unwrap();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    fn context(event: IntentBoundaryEvent, text: &str) -> HookOutput {
        HookOutput::hook_specific_additional_context(event, text)
    }

    #[test]
    fn hermes_gets_answers_it_can_read() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        std::fs::create_dir_all(gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert_eq!(
            output(
                "hermes",
                "pre_tool_call",
                HookOutput::pre_tool_use_permission("No", "")
            ),
            serde_json::json!({"decision": "block", "reason": "No"})
        );
        assert_eq!(
            output(
                "hermes",
                "post_llm_call",
                HookOutput::stop_block("Report first")
            ),
            serde_json::json!({"decision": "block", "reason": "Report first"})
        );
        // The start takes no text, so it comes with the first prompt, once.
        assert_eq!(
            output(
                "hermes",
                "on_session_start",
                context(IntentBoundaryEvent::SessionStart, "Where you are")
            ),
            Value::Null
        );
        let prompt = || {
            output(
                "hermes",
                "pre_llm_call",
                context(IntentBoundaryEvent::UserPromptSubmit, "Now"),
            )
        };
        let first = prompt()["context"].as_str().unwrap().to_owned();
        for part in ["Where you are", "Now"] {
            assert!(first.contains(part), "{first}");
        }
        assert_eq!(prompt(), serde_json::json!({"context": "Now"}));
    }

    #[test]
    fn the_others_get_the_start_of_a_session_with_its_first_prompt() {
        for (provider, start, prompt) in [
            ("opencode", "session.created", "chat.message"),
            ("openclaw", "session_start", "before_prompt_build"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            std::fs::create_dir_all(gwt_core::paths::gwt_sessions_dir()).unwrap();
            let kept = output(
                provider,
                start,
                context(IntentBoundaryEvent::SessionStart, "Where you are"),
            );
            assert_eq!(kept, Value::Null, "{provider}");
            assert_eq!(
                output(provider, prompt, HookOutput::Silent)["hookSpecificOutput"]
                    ["additionalContext"],
                "Where you are"
            );
            assert_eq!(output(provider, prompt, HookOutput::Silent), Value::Null);
            // Both can be asked to go on.
            let blocked = output(provider, "stop", HookOutput::stop_block("Report first"));
            assert_eq!(blocked["reason"], "Report first");
        }
    }

    #[test]
    fn a_hermes_turn_ends_once_and_with_its_words() {
        let end = |native_event: &str, extra: Value| {
            let input = serde_json::json!({"session_id": "h-1", "extra": extra}).to_string();
            normalize_provider_payload("hermes", native_event, &input).unwrap()
        };
        let answered = end(
            "post_llm_call",
            serde_json::json!({"user_message": "Fix it", "assistant_response": "Fixed."}),
        );
        assert_eq!(answered.event, "Stop");
        assert_eq!(answered.payload["last_assistant_message"], "Fixed.");
        assert!(!is_no_news("post_llm_call", &answered.payload));
        let done = end(
            "on_session_end",
            serde_json::json!({"completed": true, "interrupted": false}),
        );
        assert!(is_no_news("on_session_end", &done.payload));
        let helper = end(
            "post_llm_call",
            serde_json::json!({"assistant_response": "Found it.", "platform": "subagent"}),
        );
        assert!(is_no_news("post_llm_call", &helper.payload));
        let broken_off = end(
            "on_session_end",
            serde_json::json!({"completed": false, "interrupted": true}),
        );
        assert!(!is_no_news("on_session_end", &broken_off.payload));

        let asked = end(
            "pre_llm_call",
            serde_json::json!({"user_message": [
                {"type": "text", "text": "Look at"}, {"type": "image_url"},
                {"type": "text", "text": "this"}]}),
        );
        assert_eq!(asked.payload["prompt"], "Look at\nthis");
    }
}
