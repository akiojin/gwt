use gwt_agent::{Session, GWT_SESSION_ID_ENV};
use serde::Deserialize;

use super::{HookError, HookEvent};

const CODEX_THREAD_ID_ENV: &str = "CODEX_THREAD_ID";
const CODEX_PLACEHOLDER_SESSION_ID: &str = "agent-session";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GwtSessionId(String);

impl GwtSessionId {
    pub(crate) fn from_env() -> Option<Self> {
        let value = gwt_core::env::var_os(GWT_SESSION_ID_ENV)?;
        Self::parse(value.to_string_lossy().as_ref())
    }

    pub(crate) fn required_from_env(event: &str) -> Result<Self, HookError> {
        let Some(session_id) = Self::from_env() else {
            crate::cli::hook::diagnostics::stderr_line(format_args!(
                "gwtd hook runtime-state: missing GWT_SESSION_ID event={event}"
            ));
            return Err(HookError::InvalidEvent(format!(
                "missing GWT_SESSION_ID for managed hook event {event}"
            )));
        };
        Ok(session_id)
    }

    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        (!value.is_empty()).then(|| Self(value.to_string()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// Non-empty provider session id extracted from a raw hook payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookSessionId(String);

impl HookSessionId {
    fn parse(value: Option<&str>) -> Option<Self> {
        value
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| Self(id.to_string()))
    }

    pub(crate) fn is_codex_placeholder(&self) -> bool {
        self.0 == CODEX_PLACEHOLDER_SESSION_ID
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn into_string(self) -> String {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HookAgentSessionId {
    Provided(HookSessionId),
    MissingRequiredForCodex,
    MissingOptional,
}

/// Raw Claude Code / Codex hook payload. Fields are optional only at this
/// boundary so malformed provider payloads can still be parsed and logged.
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "RawHookEventWire")]
pub(crate) struct RawHookEvent {
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    tool_input: Option<serde_json::Value>,
    session_id: Option<String>,
    prompt_id: Option<String>,
    transcript_path: Option<String>,
    prompt: Option<String>,
    cwd: Option<String>,
    left_work_going: Option<bool>,
    turn_failure: Option<crate::daemon_runtime::HookTurnFailure>,
    active_skill: Option<String>,
    active_plugin: Option<String>,
}

/// Wire shape that accepts each field under its snake_case and camelCase
/// spelling as separate keys. Grok Build sends both spellings in one payload
/// (Issue #4768), which a `#[serde(alias)]` rejects as a duplicate field.
/// The snake_case (Claude-compatible) value wins; a key repeated under the
/// same spelling and type mismatches stay fail-closed.
#[derive(Deserialize)]
struct RawHookEventWire {
    tool_name: Option<String>,
    #[serde(rename = "toolName")]
    tool_name_camel: Option<String>,
    tool_use_id: Option<String>,
    #[serde(rename = "toolUseId")]
    tool_use_id_camel: Option<String>,
    tool_input: Option<serde_json::Value>,
    #[serde(rename = "toolInput")]
    tool_input_camel: Option<serde_json::Value>,
    session_id: Option<String>,
    #[serde(rename = "sessionId")]
    session_id_camel: Option<String>,
    prompt_id: Option<String>,
    #[serde(rename = "promptId")]
    prompt_id_camel: Option<String>,
    transcript_path: Option<String>,
    #[serde(rename = "transcriptPath")]
    transcript_path_camel: Option<String>,
    prompt: Option<String>,
    cwd: Option<String>,
    // Advisory metadata is optional even when a provider cannot describe it.
    background_tasks: Option<serde_json::Value>,
    session_crons: Option<serde_json::Value>,
    error: Option<serde_json::Value>,
    last_assistant_message: Option<serde_json::Value>,
    active_skill: Option<serde_json::Value>,
    #[serde(rename = "activeSkill")]
    active_skill_camel: Option<serde_json::Value>,
    active_plugin: Option<serde_json::Value>,
    #[serde(rename = "activePlugin")]
    active_plugin_camel: Option<serde_json::Value>,
}

impl From<RawHookEventWire> for RawHookEvent {
    fn from(wire: RawHookEventWire) -> Self {
        Self {
            tool_name: wire.tool_name.or(wire.tool_name_camel),
            tool_use_id: wire.tool_use_id.or(wire.tool_use_id_camel),
            tool_input: wire.tool_input.or(wire.tool_input_camel),
            session_id: wire.session_id.or(wire.session_id_camel),
            prompt_id: wire.prompt_id.or(wire.prompt_id_camel),
            transcript_path: wire.transcript_path.or(wire.transcript_path_camel),
            prompt: wire.prompt,
            cwd: wire.cwd,
            left_work_going: left_work_going(&wire.background_tasks, &wire.session_crons),
            turn_failure: advisory_string(wire.error).map(|cause| {
                crate::daemon_runtime::HookTurnFailure {
                    cause: first_chars(&cause),
                    said: advisory_string(wire.last_assistant_message)
                        .map(|said| first_chars(&said)),
                }
            }),
            active_skill: advisory_string(wire.active_skill.or(wire.active_skill_camel)),
            active_plugin: advisory_string(wire.active_plugin.or(wire.active_plugin_camel)),
        }
    }
}

/// Claude Code names both lists when a turn ends. A shape gwt does not know is
/// left out, as from a tool that says nothing.
fn left_work_going(
    tasks: &Option<serde_json::Value>,
    timers: &Option<serde_json::Value>,
) -> Option<bool> {
    let any = |list: &Option<serde_json::Value>| Some(!list.as_ref()?.as_array()?.is_empty());
    match (any(tasks), any(timers)) {
        (None, None) => None,
        (tasks, timers) => Some(tasks == Some(true) || timers == Some(true)),
    }
}

fn first_chars(text: &str) -> String {
    text.chars().take(1_000).collect()
}

fn advisory_string(value: Option<serde_json::Value>) -> Option<String> {
    value.and_then(|value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

impl RawHookEvent {
    pub(crate) fn read_from_str(input: &str) -> Result<Option<Self>, HookError> {
        if input.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(input)?))
    }

    pub(crate) fn session_id(&self) -> Option<HookSessionId> {
        HookSessionId::parse(self.session_id.as_deref())
    }

    pub(crate) fn native_prompt_id(&self) -> Option<&str> {
        self.prompt_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }

    pub(crate) fn turn_failure(&self) -> Option<&crate::daemon_runtime::HookTurnFailure> {
        self.turn_failure.as_ref()
    }

    pub(crate) fn tool_name(&self) -> Option<&str> {
        self.tool_name.as_deref()
    }

    pub(crate) fn tool_use_id(&self) -> Option<&str> {
        self.tool_use_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }

    /// What the end of a turn said about work that goes on without it.
    pub(crate) fn left_work_going(&self) -> Option<bool> {
        self.left_work_going
    }

    pub(crate) fn prompt(&self) -> Option<&str> {
        self.prompt.as_deref()
    }

    pub(crate) fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }
}

impl From<RawHookEvent> for HookEvent {
    fn from(raw: RawHookEvent) -> Self {
        Self {
            tool_name: raw.tool_name,
            tool_input: raw.tool_input,
            transcript_path: raw.transcript_path,
            cwd: raw.cwd,
            active_skill: raw.active_skill,
            active_plugin: raw.active_plugin,
        }
    }
}

pub(crate) fn resolve_hook_agent_session_id(
    session: Option<&Session>,
    hook_event: Option<&RawHookEvent>,
) -> HookAgentSessionId {
    if session.map(is_codex_session).unwrap_or(false) {
        if let Some(session_id) = codex_thread_id_from_env() {
            return HookAgentSessionId::Provided(session_id);
        }
        if let Some(session_id) = hook_event
            .and_then(RawHookEvent::session_id)
            .filter(|session_id| !session_id.is_codex_placeholder())
        {
            return HookAgentSessionId::Provided(session_id);
        }
        return HookAgentSessionId::MissingRequiredForCodex;
    }
    if let Some(session_id) = hook_event.and_then(RawHookEvent::session_id) {
        return HookAgentSessionId::Provided(session_id);
    }
    HookAgentSessionId::MissingOptional
}

fn is_codex_session(session: &Session) -> bool {
    matches!(&session.agent_id, gwt_agent::AgentId::Codex)
}

fn codex_thread_id_from_env() -> Option<HookSessionId> {
    let value = gwt_core::env::var_os(CODEX_THREAD_ID_ENV)?;
    HookSessionId::parse(Some(value.to_string_lossy().as_ref()))
}

#[cfg(test)]
mod tests {
    use gwt_agent::{AgentId, Session};
    use gwt_core::test_support::ScopedEnvOverride;

    use super::*;

    fn codex_session() -> Session {
        Session::new("/tmp/worktree", "work/recover", AgentId::Codex)
    }

    fn raw_event(session_id: &str) -> RawHookEvent {
        RawHookEvent {
            tool_name: None,
            tool_use_id: None,
            tool_input: None,
            session_id: Some(session_id.to_string()),
            prompt_id: None,
            transcript_path: None,
            prompt: None,
            cwd: None,
            active_skill: None,
            active_plugin: None,
            left_work_going: None,
            turn_failure: None,
        }
    }

    #[test]
    fn raw_hook_event_accepts_both_key_spellings_and_prefers_snake_case() {
        let raw = RawHookEvent::read_from_str(
            r#"{"sessionId":"camel","session_id":"snake","promptId":"camel-turn","prompt_id":"snake-turn","toolName":"run_command","tool_name":"Bash","transcriptPath":"/c","transcript_path":"/s"}"#,
        )
        .unwrap()
        .unwrap();

        assert_eq!(raw.session_id().unwrap().as_str(), "snake");
        assert_eq!(raw.native_prompt_id(), Some("snake-turn"));
        assert_eq!(raw.tool_name(), Some("Bash"));
        assert_eq!(raw.transcript_path.as_deref(), Some("/s"));
    }

    #[test]
    fn raw_hook_event_falls_back_to_camel_case_spelling() {
        let raw = RawHookEvent::read_from_str(r#"{"sessionId":"camel","toolName":"Read"}"#)
            .unwrap()
            .unwrap();

        assert_eq!(raw.session_id().unwrap().as_str(), "camel");
        assert_eq!(raw.tool_name(), Some("Read"));
    }

    #[test]
    fn raw_hook_event_still_rejects_a_repeated_key_and_a_type_mismatch() {
        let repeated = RawHookEvent::read_from_str(r#"{"session_id":"a","session_id":"b"}"#);
        assert!(repeated
            .unwrap_err()
            .to_string()
            .contains("duplicate field `session_id`"));

        let mismatch = RawHookEvent::read_from_str(r#"{"sessionId":42}"#);
        assert!(mismatch.unwrap_err().to_string().contains("invalid type"));
    }

    #[test]
    fn codex_hook_identity_prefers_thread_id_env_over_placeholder_payload() {
        let _thread_id =
            ScopedEnvOverride::set(CODEX_THREAD_ID_ENV, "019e4646-9d79-79f0-b74a-df9f74f9f0fd");
        let session = codex_session();

        let resolved = resolve_hook_agent_session_id(
            Some(&session),
            Some(&raw_event(CODEX_PLACEHOLDER_SESSION_ID)),
        );

        assert!(matches!(
            resolved,
            HookAgentSessionId::Provided(id)
                if id.as_str() == "019e4646-9d79-79f0-b74a-df9f74f9f0fd"
        ));
    }

    #[test]
    fn codex_hook_identity_rejects_placeholder_without_thread_id_env() {
        let _thread_id = ScopedEnvOverride::unset(CODEX_THREAD_ID_ENV);
        let session = codex_session();

        let resolved = resolve_hook_agent_session_id(
            Some(&session),
            Some(&raw_event(CODEX_PLACEHOLDER_SESSION_ID)),
        );

        assert_eq!(resolved, HookAgentSessionId::MissingRequiredForCodex);
    }

    #[test]
    fn codex_hook_identity_uses_raw_payload_when_thread_id_env_is_missing() {
        let _thread_id = ScopedEnvOverride::unset(CODEX_THREAD_ID_ENV);
        let session = codex_session();

        let resolved = resolve_hook_agent_session_id(
            Some(&session),
            Some(&raw_event("019e4646-9d79-79f0-b74a-df9f74f9f0fd")),
        );

        assert!(matches!(
            resolved,
            HookAgentSessionId::Provided(id)
                if id.as_str() == "019e4646-9d79-79f0-b74a-df9f74f9f0fd"
        ));
    }

    #[test]
    fn grok_hook_identity_accepts_camel_case_wire_fields() {
        let raw = RawHookEvent::read_from_str(
            r#"{
                "sessionId":"grok-session",
                "toolName":"ask_user_question",
                "toolUseId":"grok-tool-call",
                "toolInput":{"question":"Continue?"},
                "transcriptPath":"/tmp/grok-transcript.jsonl",
                "cwd":"/tmp/worktree"
            }"#,
        )
        .expect("valid Grok hook payload")
        .expect("non-empty Grok hook payload");

        assert_eq!(
            raw.session_id().map(|id| id.into_string()).as_deref(),
            Some("grok-session")
        );
        assert_eq!(raw.tool_name(), Some("ask_user_question"));
        assert_eq!(raw.tool_use_id(), Some("grok-tool-call"));
        assert_eq!(raw.cwd(), Some("/tmp/worktree"));
        let canonical = HookEvent::from(raw);
        assert_eq!(
            canonical.transcript_path.as_deref(),
            Some("/tmp/grok-transcript.jsonl")
        );
        assert_eq!(
            canonical
                .tool_input
                .as_ref()
                .and_then(|input| input.get("question"))
                .and_then(serde_json::Value::as_str),
            Some("Continue?")
        );
    }
}
