//! Service layer for Custom Agent CRUD operations exposed to the Settings UI.
//!
//! Single library surface that composes:
//!
//! - `gwt-agent::store` for TOML persistence
//! - `gwt-agent::presets` for preset catalog and seed dispatch
//! - `gwt-ai::models_probe::list_model_ids_blocking` for `/v1/models` probe

use std::path::Path;

use gwt_agent::{
    edit_stored_custom_agents_at_path, is_secret_env_key, list_presets as agent_list_presets,
    load_custom_agents_from_path, seed_agent, CustomCodingAgent, PresetDefinition, PresetError,
    PresetId, StoredCustomAgent, REDACTED_PLACEHOLDER,
};
use gwt_ai::models_probe::{list_model_ids_blocking, ProbeError};
use serde_json::Value;

/// Return the catalog of built-in presets.
pub fn list_presets() -> Vec<PresetDefinition> {
    agent_list_presets()
}

/// Structured error variant exposed to the Settings UI.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CustomAgentsServiceError {
    /// The supplied config path could not be read / written / parsed.
    #[error("storage error: {0}")]
    Storage(String),
    /// A custom agent with the requested id already exists.
    #[error("a custom agent with id `{0}` already exists")]
    Duplicate(String),
    /// The payload failed validation (empty / non-matching id, invalid url, …).
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// No matching custom agent was found for the given id.
    #[error("custom agent `{0}` not found")]
    NotFound(String),
    /// `/v1/models` probe failure, forwarded verbatim.
    #[error("probe error: {0}")]
    Probe(#[from] ProbeError),
}

impl From<String> for CustomAgentsServiceError {
    fn from(value: String) -> Self {
        Self::Storage(value)
    }
}

impl From<PresetError> for CustomAgentsServiceError {
    fn from(value: PresetError) -> Self {
        Self::InvalidInput(value.to_string())
    }
}

/// List every custom agent currently stored in the given config file.
pub fn list_custom_agents(
    config_path: &Path,
) -> Result<Vec<CustomCodingAgent>, CustomAgentsServiceError> {
    Ok(load_custom_agents_from_path(config_path)?)
}

/// Probe an OpenAI-compatible `/v1/models` endpoint. Returns the discovered
/// model IDs verbatim, or a [`ProbeError`] wrapped in the service error enum.
/// SPEC-1921 FR-061.
pub fn probe_backend(base_url: &str, api_key: &str) -> Result<Vec<String>, ProbeError> {
    list_model_ids_blocking(base_url, api_key)
}

/// SPEC-1921 SC-023 (2026-05-18 amendment): persist a brand-new External
/// Agent (gwt が built-in として知らない CLI) under
/// `[tools.customCodingAgents.*]`. Rejects rows whose `command` matches a
/// built-in agent's package name (`@anthropic-ai/claude-code`,
/// `@openai/codex`, …) so impersonation never reaches disk — those LLM
/// redirection use cases belong to the `Agent Backends` surface.
pub fn add_external_agent(
    config_path: &Path,
    agent: CustomCodingAgent,
) -> Result<CustomCodingAgent, CustomAgentsServiceError> {
    use gwt_agent::custom::ExternalAgentValidationError;

    match agent.validate_external_only() {
        Ok(()) => {}
        Err(ExternalAgentValidationError::InvalidFields) => {
            return Err(CustomAgentsServiceError::InvalidInput(format!(
                "invalid agent id or fields: {}",
                agent.id
            )));
        }
        Err(ExternalAgentValidationError::BuiltInImpersonation {
            builtin_display_name,
            command,
        }) => {
            return Err(CustomAgentsServiceError::InvalidInput(format!(
                "command `{command}` impersonates the built-in {builtin_display_name} \
                 package; use Agent Backends in Tools and accounts to redirect that \
                 agent's LLM traffic instead",
            )));
        }
    }

    add_entry(config_path, agent)
}

fn add_entry(
    config_path: &Path,
    agent: CustomCodingAgent,
) -> Result<CustomCodingAgent, CustomAgentsServiceError> {
    edit_stored_custom_agents_at_path(config_path, |entries| {
        if entries.iter().any(|entry| entry.agent.id == agent.id) {
            return Err(CustomAgentsServiceError::Duplicate(agent.id));
        }
        entries.push(StoredCustomAgent::new(agent.clone()));
        Ok(agent)
    })
}

/// Persist a new custom agent seeded from the selected preset. Fails if the id
/// already exists or the preset payload fails validation.
/// Does NOT re-run the `/v1/models` probe; callers are expected to call
/// [`probe_backend`] first and only invoke this function once the Save
/// button's `last_probe_ok` gate is true (SPEC-1921 FR-061).
pub fn add_from_preset(
    config_path: &Path,
    preset_id: PresetId,
    payload: &Value,
) -> Result<CustomCodingAgent, CustomAgentsServiceError> {
    let agent = seed_agent(preset_id, payload)?;

    add_entry(config_path, agent)
}

/// Update an existing custom agent in place. The agent id must match an
/// existing entry; returns `NotFound` otherwise. Preserves any sibling
/// TOML tables (e.g. `models`) via the stored `raw` table. Returns the
/// persisted agent so callers do not need a pre-save clone to echo back.
pub fn update_custom_agent(
    config_path: &Path,
    updated: CustomCodingAgent,
) -> Result<CustomCodingAgent, CustomAgentsServiceError> {
    if !updated.validate() {
        return Err(CustomAgentsServiceError::InvalidInput(format!(
            "invalid agent id or fields: {}",
            updated.id
        )));
    }
    edit_stored_custom_agents_at_path(config_path, |entries| {
        let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.agent.id == updated.id)
        else {
            return Err(CustomAgentsServiceError::NotFound(updated.id));
        };
        let mut updated = updated;
        preserve_redacted_secret_env_values(&mut updated, &entry.agent);
        // The placeholder is what the screen shows for a secret, never a value.
        // Two secrets renamed at once leave no way to tell which is which.
        if let Some((key, _)) = updated
            .env
            .iter()
            .find(|(key, value)| *value == REDACTED_PLACEHOLDER && is_secret_env_key(key))
        {
            return Err(CustomAgentsServiceError::InvalidInput(format!(
                "the value of {key} is unknown after the rename; enter it again, or rename one secret at a time"
            )));
        }
        entry.agent = updated.clone();
        Ok(updated)
    })
}

fn preserve_redacted_secret_env_values(
    updated: &mut CustomCodingAgent,
    existing: &CustomCodingAgent,
) {
    let removed_secret_values: Vec<String> = existing
        .env
        .iter()
        .filter_map(|(key, value)| {
            if is_secret_env_key(key) && !updated.env.contains_key(key) {
                Some(value.clone())
            } else {
                None
            }
        })
        .collect();
    let placeholder_new_secret_keys: Vec<String> = updated
        .env
        .iter()
        .filter_map(|(key, value)| {
            if value == REDACTED_PLACEHOLDER
                && is_secret_env_key(key)
                && !existing.env.contains_key(key)
            {
                Some(key.clone())
            } else {
                None
            }
        })
        .collect();

    for (key, value) in &mut updated.env {
        if value == REDACTED_PLACEHOLDER && is_secret_env_key(key) {
            if let Some(existing_value) = existing.env.get(key) {
                *value = existing_value.clone();
            }
        }
    }

    if removed_secret_values.len() == 1 && placeholder_new_secret_keys.len() == 1 {
        if let Some(value) = updated.env.get_mut(&placeholder_new_secret_keys[0]) {
            if value == REDACTED_PLACEHOLDER {
                *value = removed_secret_values[0].clone();
            }
        }
    }
}

/// Remove the custom agent with the given id. Returns `NotFound` if no
/// matching entry exists.
pub fn delete_custom_agent(
    config_path: &Path,
    agent_id: &str,
) -> Result<(), CustomAgentsServiceError> {
    edit_stored_custom_agents_at_path(config_path, |entries| {
        let original_len = entries.len();
        entries.retain(|entry| entry.agent.id != agent_id);
        if entries.len() == original_len {
            return Err(CustomAgentsServiceError::NotFound(agent_id.to_string()));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_agent::{ClaudeCodeOpenaiCompatInput, REDACTED_PLACEHOLDER};

    fn sample_input() -> ClaudeCodeOpenaiCompatInput {
        ClaudeCodeOpenaiCompatInput {
            id: "claude-code-openai".to_string(),
            display_name: "Claude Code (OpenAI-compat)".to_string(),
            base_url: "http://192.168.100.166:32768".to_string(),
            api_key: "sk_cwPkycrPTZBYQ8vFXsc3O0wkrvt36VSh".to_string(),
            default_model: "openai/gpt-oss-20b".to_string(),
        }
    }

    fn sample_payload(input: &ClaudeCodeOpenaiCompatInput) -> Value {
        serde_json::to_value(input).unwrap()
    }

    fn add_sample_from_preset(
        path: &Path,
        input: &ClaudeCodeOpenaiCompatInput,
    ) -> Result<CustomCodingAgent, CustomAgentsServiceError> {
        add_from_preset(
            path,
            PresetId::ClaudeCodeOpenaiCompat,
            &sample_payload(input),
        )
    }

    #[test]
    fn list_presets_includes_claude_code_openai_compat() {
        let presets = list_presets();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].id, PresetId::ClaudeCodeOpenaiCompat);
        assert!(presets[0].label.contains("OpenAI-compat"));
    }

    #[test]
    fn add_from_preset_creates_entry_and_persists_all_env() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let input = sample_input();

        let agent = add_sample_from_preset(&path, &input).expect("save");

        assert_eq!(agent.id, input.id);
        assert_eq!(agent.env.len(), 11);
        assert!(!agent.env.contains_key("CLAUDE_CODE_NO_FLICKER"));
        assert_eq!(agent.env["ANTHROPIC_API_KEY"], input.api_key);
        assert_eq!(agent.env["ANTHROPIC_BASE_URL"], input.base_url);

        let reloaded = list_custom_agents(&path).unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].env.len(), 11);
        assert!(!reloaded[0].env.contains_key("CLAUDE_CODE_NO_FLICKER"));
        assert_eq!(
            reloaded[0].env["ANTHROPIC_DEFAULT_OPUS_MODEL"],
            input.default_model
        );
    }

    #[test]
    fn generic_add_from_preset_creates_entry_and_persists_all_env() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let input = sample_input();
        let payload = sample_payload(&input);

        let agent =
            add_from_preset(&path, PresetId::ClaudeCodeOpenaiCompat, &payload).expect("save");

        assert_eq!(agent.id, input.id);
        assert_eq!(agent.env.len(), 11);
        assert!(!agent.env.contains_key("CLAUDE_CODE_NO_FLICKER"));
        assert_eq!(agent.env["ANTHROPIC_API_KEY"], input.api_key);
        assert_eq!(agent.env["ANTHROPIC_BASE_URL"], input.base_url);

        let reloaded = list_custom_agents(&path).unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(
            reloaded[0].env["ANTHROPIC_DEFAULT_OPUS_MODEL"],
            input.default_model
        );
    }

    #[test]
    fn generic_add_from_preset_rejects_malformed_payload_as_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let payload = serde_json::json!({
            "id": "claude-code-openai"
        });

        let err = add_from_preset(&path, PresetId::ClaudeCodeOpenaiCompat, &payload).unwrap_err();

        assert!(matches!(err, CustomAgentsServiceError::InvalidInput(_)));
        assert!(list_custom_agents(&path).unwrap().is_empty());
    }

    #[test]
    fn add_from_preset_rejects_duplicate_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let input = sample_input();

        add_sample_from_preset(&path, &input).expect("first save");
        let err = add_sample_from_preset(&path, &input).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::Duplicate(_)));
    }

    #[test]
    fn add_from_preset_rejects_empty_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut input = sample_input();
        input.id = String::new();
        let err = add_sample_from_preset(&path, &input).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::InvalidInput(_)));
    }

    #[test]
    fn add_from_preset_rejects_id_with_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut input = sample_input();
        input.id = "has spaces".to_string();
        let err = add_sample_from_preset(&path, &input).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::InvalidInput(_)));
    }

    #[test]
    fn add_from_preset_rejects_non_http_base_url() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut input = sample_input();
        input.base_url = "ws://example.com".to_string();
        let err = add_sample_from_preset(&path, &input).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::InvalidInput(_)));
    }

    #[test]
    fn add_from_preset_rejects_empty_api_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut input = sample_input();
        input.api_key = String::new();
        let err = add_sample_from_preset(&path, &input).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::InvalidInput(_)));
    }

    #[test]
    fn add_from_preset_rejects_empty_default_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut input = sample_input();
        input.default_model = String::new();
        let err = add_sample_from_preset(&path, &input).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::InvalidInput(_)));
    }

    #[test]
    fn update_custom_agent_modifies_existing_entry_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let input = sample_input();
        let mut agent = add_sample_from_preset(&path, &input).unwrap();

        agent.display_name = "Renamed Claude".to_string();
        agent
            .env
            .insert("CUSTOM_EXTRA".to_string(), "value".to_string());
        update_custom_agent(&path, agent).expect("update");

        let reloaded = list_custom_agents(&path).unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].display_name, "Renamed Claude");
        assert_eq!(
            reloaded[0].env.get("CUSTOM_EXTRA").map(String::as_str),
            Some("value")
        );
    }

    #[test]
    fn update_custom_agent_preserves_existing_secret_env_when_placeholder_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let input = sample_input();
        let mut agent = add_sample_from_preset(&path, &input).unwrap();
        let original_api_key = agent.env["ANTHROPIC_API_KEY"].clone();

        agent.display_name = "Renamed Claude".to_string();
        agent.env.insert(
            "ANTHROPIC_API_KEY".to_string(),
            REDACTED_PLACEHOLDER.to_string(),
        );
        agent.env.insert(
            "ANTHROPIC_BASE_URL".to_string(),
            "http://updated.example".to_string(),
        );

        let saved = update_custom_agent(&path, agent).expect("update");
        let reloaded = list_custom_agents(&path).unwrap();

        assert_eq!(saved.env["ANTHROPIC_API_KEY"], original_api_key);
        assert_eq!(reloaded[0].env["ANTHROPIC_API_KEY"], original_api_key);
        assert_eq!(
            reloaded[0].env["ANTHROPIC_BASE_URL"],
            "http://updated.example"
        );
        assert_eq!(reloaded[0].display_name, "Renamed Claude");
    }

    #[test]
    fn update_custom_agent_preserves_secret_env_when_placeholder_key_is_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let input = sample_input();
        let mut agent = add_sample_from_preset(&path, &input).unwrap();
        let original_api_key = agent.env["ANTHROPIC_API_KEY"].clone();

        agent.env.remove("ANTHROPIC_API_KEY");
        agent.env.insert(
            "ANTHROPIC_AUTH_TOKEN".to_string(),
            REDACTED_PLACEHOLDER.to_string(),
        );

        let saved = update_custom_agent(&path, agent).expect("update");
        let reloaded = list_custom_agents(&path).unwrap();

        assert!(!saved.env.contains_key("ANTHROPIC_API_KEY"));
        assert_eq!(saved.env["ANTHROPIC_AUTH_TOKEN"], original_api_key);
        assert_eq!(reloaded[0].env["ANTHROPIC_AUTH_TOKEN"], original_api_key);
    }

    #[test]
    fn update_custom_agent_refuses_two_renamed_secrets_instead_of_losing_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut agent = add_sample_from_preset(&path, &sample_input()).unwrap();
        agent
            .env
            .insert("FIRST_TOKEN".to_string(), "first".to_string());
        let mut agent = update_custom_agent(&path, agent).unwrap();
        for (old, new) in [
            ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"),
            ("FIRST_TOKEN", "SECOND_TOKEN"),
        ] {
            agent.env.remove(old);
            agent
                .env
                .insert(new.to_string(), REDACTED_PLACEHOLDER.to_string());
        }

        let refused = update_custom_agent(&path, agent).unwrap_err();

        assert!(matches!(refused, CustomAgentsServiceError::InvalidInput(_)));
        let kept = list_custom_agents(&path).unwrap();
        assert_eq!(kept[0].env["FIRST_TOKEN"], "first");
    }

    #[test]
    fn update_custom_agent_returns_not_found_for_unknown_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut agent =
            gwt_agent::claude_code_openai_compat_preset("missing", "X", "http://a", "k", "m");
        agent.id = "missing".to_string();
        let err = update_custom_agent(&path, agent).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::NotFound(_)));
    }

    #[test]
    fn delete_custom_agent_removes_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let input = sample_input();
        add_sample_from_preset(&path, &input).unwrap();

        delete_custom_agent(&path, &input.id).expect("delete");
        let reloaded = list_custom_agents(&path).unwrap();
        assert!(reloaded.is_empty());
    }

    #[test]
    fn delete_custom_agent_returns_not_found_for_unknown_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let err = delete_custom_agent(&path, "ghost").unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::NotFound(_)));
    }

    #[test]
    fn list_custom_agents_returns_empty_for_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.toml");
        let agents = list_custom_agents(&path).expect("list");
        assert!(agents.is_empty());
    }

    #[test]
    fn probe_backend_rejects_non_http_scheme() {
        let err = probe_backend("ws://example.com", "k").unwrap_err();
        assert!(matches!(err, ProbeError::InvalidUrl(_)));
    }

    #[test]
    fn preset_id_serializes_as_snake_case() {
        let json = serde_json::to_string(&PresetId::ClaudeCodeOpenaiCompat).unwrap();
        assert_eq!(json, "\"claude_code_openai_compat\"");
    }

    fn external_agent_sample(id: &str, command: &str) -> CustomCodingAgent {
        use gwt_agent::custom::{CustomAgentType, ModeArgs};
        use std::collections::HashMap;
        CustomCodingAgent {
            id: id.into(),
            display_name: "Aider".into(),
            agent_type: CustomAgentType::Command,
            command: command.into(),
            default_args: vec![],
            mode_args: Some(ModeArgs::default()),
            skip_permissions_args: vec![],
            env: HashMap::new(),
            supports_resume_picker: false,
        }
    }

    #[test]
    fn add_external_agent_persists_unrelated_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let agent = external_agent_sample("aider", "aider");
        let saved = add_external_agent(&path, agent).expect("save");
        assert_eq!(saved.id, "aider");
        let listed = list_custom_agents(&path).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].command, "aider");
    }

    #[test]
    fn add_external_agent_rejects_built_in_impersonation() {
        // SPEC-1921 SC-023: the External Agent add path MUST refuse rows
        // whose `command` matches a built-in agent's package, with a
        // message routing the user to `Agent Backends`.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for command in [
            "@anthropic-ai/claude-code",
            "@anthropic-ai/claude-code@latest",
            "@openai/codex",
        ] {
            let agent = external_agent_sample("forbidden", command);
            let err = add_external_agent(&path, agent).unwrap_err();
            let message = match err {
                CustomAgentsServiceError::InvalidInput(msg) => msg,
                other => panic!("expected InvalidInput, got {other:?}"),
            };
            assert!(
                message.contains("impersonates") && message.contains("Agent Backends"),
                "error must route user to Agent Backends: {message}"
            );
        }
    }

    #[test]
    fn add_external_agent_rejects_duplicate_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        add_external_agent(&path, external_agent_sample("aider", "aider")).expect("first save");
        let err = add_external_agent(&path, external_agent_sample("aider", "aider")).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::Duplicate(_)));
    }

    #[test]
    fn add_external_agent_rejects_invalid_field_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut agent = external_agent_sample("bad", "cmd");
        agent.id = String::new();
        let err = add_external_agent(&path, agent).unwrap_err();
        assert!(matches!(err, CustomAgentsServiceError::InvalidInput(_)));
    }

    #[test]
    fn overlapping_changes_all_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for index in 0..8 {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    let mut input = sample_input();
                    input.id = format!("agent-{index}");
                    start.wait();
                    add_sample_from_preset(path, &input).unwrap();
                });
            }
        });
        let saved = list_custom_agents(&path).unwrap();
        assert_eq!(saved.len(), 8, "a change was overwritten: {saved:?}");
    }
}
