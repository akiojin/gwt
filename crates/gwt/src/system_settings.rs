//! System Settings service + dispatch helpers (SPEC-1933 US-4 / FR-007).
//!
//! Exposes the global `[ai].language` field of `~/.gwt/config.toml` to the
//! frontend's Settings > System tab via two WebSocket events:
//!
//! - [`crate::protocol::FrontendEvent::GetSystemSettings`] →
//!   [`crate::protocol::BackendEvent::SystemSettings`]
//! - [`crate::protocol::FrontendEvent::UpdateSystemSettings`] →
//!   [`crate::protocol::BackendEvent::SystemSettingsUpdated`] /
//!   [`crate::protocol::BackendEvent::SystemSettingsError`]
//!
//! Validation: the only currently-accepted values for `language` are `auto`,
//! `en`, and `ja`. Anything else is rejected with
//! [`SystemSettingsError::InvalidLanguage`] so the frontend dropdown stays
//! the source of truth for allowed values.

use std::path::Path;

use gwt_config::{AgentResourceConfig, BoardProviderKind, Settings};

use crate::protocol::{AgentResourceSettings, BackendEvent};

/// Service-layer error for System Settings operations. Mapped to
/// [`BackendEvent::SystemSettingsError`] in the dispatch layer.
#[derive(Debug, thiserror::Error)]
pub enum SystemSettingsError {
    #[error("invalid language `{0}`: expected `auto`, `en`, or `ja`")]
    InvalidLanguage(String),
    #[error("invalid board provider `{0}`: expected `local`")]
    InvalidBoardProvider(String),
    #[error("{0} is no longer a Board source; the Board is kept on GitHub Discussions")]
    RemovedBoardProvider(&'static str),
    /// SPEC #1921 Phase 86 (#3813): agent resource policy failed validation.
    #[error("invalid agent resource policy: {0}")]
    InvalidAgentResource(String),
    #[error("invalid Monitor preview line count `{0}`: expected an integer from 3 to 10")]
    InvalidWorksPreviewLines(u32),
    #[error("config storage error: {0}")]
    Storage(String),
}

/// Whitelist of language values the System tab can persist. Kept as a
/// constant so the dispatch validator and (future) tests share it.
pub const ALLOWED_LANGUAGES: &[&str] = &["auto", "en", "ja"];

/// The Board provider values that can still be asked for. A `slack` or `teams`
/// saved earlier stays in its file and is not offered or used
/// (board-remote-discussion-sync FR-018).
pub const ALLOWED_BOARD_PROVIDERS: &[&str] = &["local"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemSettingsSnapshot {
    pub auto_apply_updates: bool,
    pub language: String,
    pub codex_trust_managed_hooks: Option<bool>,
    pub board_provider: String,
    /// SPEC #1921 Phase 86 (#3813): effective agent process-tree policy.
    pub agent_resource: AgentResourceConfig,
    pub works_preview_lines: u32,
}

/// Validate that `value` is one of [`ALLOWED_BOARD_PROVIDERS`] (case-insensitive,
/// trimmed) and return the canonical lowercase form plus its [`BoardProviderKind`].
pub fn validate_board_provider(
    value: &str,
) -> Result<(String, BoardProviderKind), SystemSettingsError> {
    let trimmed = value.trim().to_lowercase();
    match trimmed.as_str() {
        "local" => Ok((trimmed, BoardProviderKind::Local)),
        "slack" => Err(SystemSettingsError::RemovedBoardProvider("Slack")),
        "teams" => Err(SystemSettingsError::RemovedBoardProvider("Teams")),
        _ => Err(SystemSettingsError::InvalidBoardProvider(value.to_string())),
    }
}

/// Validate that `value` is one of [`ALLOWED_LANGUAGES`] (case-insensitive,
/// trimmed). Returns the canonical lowercase value on success.
pub fn validate_language(value: &str) -> Result<String, SystemSettingsError> {
    let trimmed = value.trim().to_lowercase();
    if ALLOWED_LANGUAGES.iter().any(|allowed| *allowed == trimmed) {
        Ok(trimmed)
    } else {
        Err(SystemSettingsError::InvalidLanguage(value.to_string()))
    }
}

/// Read the current global language from `path`. Returns `auto` when the
/// config file does not exist (matching [`Settings::default`]).
pub fn read_language(path: &Path) -> Result<String, SystemSettingsError> {
    Ok(read_settings(path)?.language)
}

pub fn read_settings(path: &Path) -> Result<SystemSettingsSnapshot, SystemSettingsError> {
    let settings = if path.exists() {
        Settings::load_from_path(path)
            .map_err(|err| SystemSettingsError::Storage(err.to_string()))?
    } else {
        Settings::default()
    };
    Ok(SystemSettingsSnapshot {
        auto_apply_updates: settings.auto_apply_updates.unwrap_or(false),
        language: settings
            .ai
            .language
            .clone()
            .unwrap_or_else(|| "auto".to_string()),
        codex_trust_managed_hooks: Some(codex_trust_managed_hooks_enabled(&settings)),
        board_provider: BoardProviderKind::Local.as_str().to_string(),
        agent_resource: settings.agent.resource.clone(),
        works_preview_lines: effective_works_preview_lines(&settings),
    })
}

/// Persist `language` into `path` under `[ai].language`. Returns the
/// canonical value that was written so the dispatch layer can echo it
/// back to the frontend.
pub fn write_language(path: &Path, language: &str) -> Result<String, SystemSettingsError> {
    Ok(write_settings(path, language, None, None, None, None)?.language)
}

pub fn write_settings(
    path: &Path,
    language: &str,
    codex_trust_managed_hooks: Option<bool>,
    board_provider: Option<&str>,
    agent_resource: Option<&AgentResourceConfig>,
    works_preview_lines: Option<u32>,
) -> Result<SystemSettingsSnapshot, SystemSettingsError> {
    let canonical = validate_language(language)?;
    // Only the one source can be asked for, so there is nothing to store, and a
    // choice saved earlier stays as it was written.
    board_provider.map(validate_board_provider).transpose()?;
    if let Some(lines) = works_preview_lines {
        if !(3..=10).contains(&lines) {
            return Err(SystemSettingsError::InvalidWorksPreviewLines(lines));
        }
    }
    if let Some(resource) = agent_resource {
        resource
            .validate()
            .map_err(|error| SystemSettingsError::InvalidAgentResource(error.to_string()))?;
    }
    let settings = Settings::update_at_path(path, |settings| {
        settings.ai.language = Some(canonical.clone());
        if let Some(value) = codex_trust_managed_hooks {
            settings.agent.codex_trust_managed_hooks = Some(value);
        }
        if let Some(resource) = agent_resource {
            settings.agent.resource = resource.clone();
        }
        if let Some(lines) = works_preview_lines {
            settings.works_preview_lines = Some(lines);
        }
        Ok(settings.clone())
    })
    .map_err(|error| SystemSettingsError::Storage(error.to_string()))?;
    Ok(SystemSettingsSnapshot {
        auto_apply_updates: settings.auto_apply_updates.unwrap_or(false),
        language: canonical,
        codex_trust_managed_hooks: Some(codex_trust_managed_hooks_enabled(&settings)),
        board_provider: BoardProviderKind::Local.as_str().to_string(),
        agent_resource: settings.agent.resource.clone(),
        works_preview_lines: effective_works_preview_lines(&settings),
    })
}

fn effective_works_preview_lines(settings: &Settings) -> u32 {
    settings
        .works_preview_lines
        .filter(|lines| (3..=10).contains(lines))
        .unwrap_or(3)
}

fn codex_trust_managed_hooks_enabled(settings: &Settings) -> bool {
    settings.agent.codex_trust_managed_hooks != Some(false)
}

// --- Board provider configuration (SPEC-2963 FR-006) ------------------------
// Non-secret provider fields (client id, default channel, tenant id) live in
// `[board.slack]` / `[board.teams]` of `config.toml`; the OAuth client secret
// is captured here too but routed to the secure credential store, never to
// `config.toml`. The settings UI edits these so the user does not hand-edit
// `config.toml`.

use crate::board_remote::token_store;

/// Snapshot of the editable provider configuration surfaced to the settings UI.
/// Secrets are never returned — only a `*_has_secret` flag so the UI can show
/// "configured" without echoing the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardProviderConfigSnapshot {
    pub slack_client_id: Option<String>,
    pub slack_default_channel: Option<String>,
    pub slack_has_secret: bool,
    pub teams_client_id: Option<String>,
    pub teams_tenant_id: Option<String>,
    pub teams_default_channel: Option<String>,
    /// Fixed loopback port for the OAuth callback. The redirect URL the user
    /// must register is `http://127.0.0.1:<port>/oauth/callback`.
    pub oauth_redirect_port: u16,
    pub discussions: gwt_config::BoardDiscussionsConfig,
}

impl Default for BoardProviderConfigSnapshot {
    fn default() -> Self {
        Self {
            slack_client_id: None,
            slack_default_channel: None,
            slack_has_secret: false,
            teams_client_id: None,
            teams_tenant_id: None,
            teams_default_channel: None,
            oauth_redirect_port: gwt_config::DEFAULT_OAUTH_REDIRECT_PORT,
            discussions: Default::default(),
        }
    }
}

fn load_settings_or_default(path: &Path) -> Result<Settings, SystemSettingsError> {
    if path.exists() {
        Settings::load_from_path(path).map_err(|err| SystemSettingsError::Storage(err.to_string()))
    } else {
        Ok(Settings::default())
    }
}

/// Read, change and save under one lock. Saving what was read earlier would
/// undo a setting another save wrote in between.
fn update_settings(
    path: &Path,
    change: impl FnOnce(&mut Settings),
) -> Result<(), SystemSettingsError> {
    Settings::update_at_path(path, |settings| {
        change(settings);
        Ok(())
    })
    .map_err(|error| SystemSettingsError::Storage(error.to_string()))
}

fn normalize_field(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Read the current provider config from `path` and secret presence from
/// `credentials_dir`.
pub fn read_board_provider_config_in(
    path: &Path,
    credentials_dir: &Path,
) -> Result<BoardProviderConfigSnapshot, SystemSettingsError> {
    let settings = load_settings_or_default(path)?;
    let slack_has_secret = token_store::load_secret_in(credentials_dir, "slack")
        .ok()
        .flatten()
        .is_some();
    Ok(BoardProviderConfigSnapshot {
        slack_client_id: settings.board.slack.client_id.clone(),
        slack_default_channel: settings.board.slack.default_channel.clone(),
        slack_has_secret,
        teams_client_id: settings.board.teams.client_id.clone(),
        teams_tenant_id: settings.board.teams.tenant_id.clone(),
        teams_default_channel: settings.board.teams.default_channel.clone(),
        oauth_redirect_port: settings.board.oauth_redirect_port,
        discussions: settings.board.discussions.clone(),
    })
}

/// Persist the OAuth callback port into `[board]` of `config.toml`. A `0` value
/// resets to the default ([`gwt_config::DEFAULT_OAUTH_REDIRECT_PORT`]). Returns
/// the canonical port written. Takes effect on the next launch (the dedicated
/// callback listener binds the port at server boot).
pub fn write_oauth_redirect_port(path: &Path, port: u16) -> Result<u16, SystemSettingsError> {
    let canonical = if port == 0 {
        gwt_config::DEFAULT_OAUTH_REDIRECT_PORT
    } else {
        port
    };
    update_settings(path, |settings| {
        settings.board.oauth_redirect_port = canonical;
    })?;
    Ok(canonical)
}

/// Persist the switch and category of the canonical Board on GitHub
/// Discussions. A blank category resets to the default.
pub fn write_board_discussions(
    path: &Path,
    enabled: Option<bool>,
    category: Option<String>,
) -> Result<(), SystemSettingsError> {
    update_settings(path, |settings| {
        let discussions = &mut settings.board.discussions;
        if let Some(enabled) = enabled {
            discussions.enabled = enabled;
        }
        if category.is_some() {
            discussions.category = normalize_field(&category)
                .unwrap_or_else(|| gwt_config::BoardDiscussionsConfig::default().category);
        }
    })
}

/// Persist the address the machines of one person share through. Empty is off.
pub fn write_task_sharing_remote(path: &Path, remote: &str) -> Result<(), SystemSettingsError> {
    update_settings(path, |settings| {
        settings.task_sharing.remote = remote.into()
    })
}

/// Persist whether running work says how far it is in its Issue's claim.
pub fn write_share_progress(path: &Path, enabled: bool) -> Result<(), SystemSettingsError> {
    update_settings(path, |settings| settings.team.share_progress = enabled)
}

/// Read the current provider config using the default credentials directory.
pub fn read_board_provider_config(
    path: &Path,
) -> Result<BoardProviderConfigSnapshot, SystemSettingsError> {
    read_board_provider_config_in(path, &token_store::default_dir())
}

/// Persist provider config: non-secret fields to `path`, the client secret to
/// `credentials_dir`. A `Some("")` field clears that value; `None` leaves it
/// unchanged. The secret follows the same rule but is never written to
/// `config.toml`.
#[allow(clippy::too_many_arguments)]
pub fn write_board_provider_config_in(
    path: &Path,
    credentials_dir: &Path,
    provider: &str,
    client_id: Option<String>,
    default_channel: Option<String>,
    tenant_id: Option<String>,
    client_secret: Option<String>,
) -> Result<BoardProviderConfigSnapshot, SystemSettingsError> {
    let provider_key = match provider.trim().to_lowercase().as_str() {
        "slack" => "slack",
        "teams" => "teams",
        "local" => {
            return Err(SystemSettingsError::InvalidBoardProvider(
                "local has no provider configuration".to_string(),
            ))
        }
        _ => {
            return Err(SystemSettingsError::InvalidBoardProvider(
                provider.to_string(),
            ))
        }
    };

    update_settings(path, |settings| match provider_key {
        "slack" => {
            if let Some(v) = &client_id {
                settings.board.slack.client_id = normalize_field(&Some(v.clone()));
            }
            if let Some(v) = &default_channel {
                settings.board.slack.default_channel = normalize_field(&Some(v.clone()));
            }
        }
        _ => {
            if let Some(v) = &client_id {
                settings.board.teams.client_id = normalize_field(&Some(v.clone()));
            }
            if let Some(v) = &tenant_id {
                settings.board.teams.tenant_id = normalize_field(&Some(v.clone()));
            }
            if let Some(v) = &default_channel {
                settings.board.teams.default_channel = normalize_field(&Some(v.clone()));
            }
        }
    })?;

    if let Some(secret) = client_secret {
        let trimmed = secret.trim();
        let result = if trimmed.is_empty() {
            token_store::clear_secret_in(credentials_dir, provider_key)
        } else {
            token_store::save_secret_in(credentials_dir, provider_key, trimmed)
        };
        result.map_err(|err| SystemSettingsError::Storage(err.to_string()))?;
    }

    read_board_provider_config_in(path, credentials_dir)
}

/// Persist provider config using the default credentials directory.
pub fn write_board_provider_config(
    path: &Path,
    provider: &str,
    client_id: Option<String>,
    default_channel: Option<String>,
    tenant_id: Option<String>,
    client_secret: Option<String>,
) -> Result<BoardProviderConfigSnapshot, SystemSettingsError> {
    write_board_provider_config_in(
        path,
        &token_store::default_dir(),
        provider,
        client_id,
        default_channel,
        tenant_id,
        client_secret,
    )
}

/// Build the [`BackendEvent::BoardAuthStatus`] event carrying remote provider
/// sign-in state plus the editable (non-secret) config view. Shared by the
/// `GetBoardAuthStatus` reply path and the OAuth `/oauth/callback` broadcast so
/// both surfaces report identical state (FR-012: the settings UI updates after
/// a browser sign-in without a manual Refresh).
pub fn board_auth_status_event(message: Option<String>) -> BackendEvent {
    let config = Settings::global_config_path()
        .and_then(|path| read_board_provider_config(&path).ok())
        .unwrap_or_default();
    BackendEvent::BoardAuthStatus {
        slack: crate::board_remote::signin::is_signed_in("slack"),
        teams: crate::board_remote::signin::is_signed_in("teams"),
        message,
        slack_client_id: config.slack_client_id,
        slack_default_channel: config.slack_default_channel,
        slack_has_secret: config.slack_has_secret,
        teams_client_id: config.teams_client_id,
        teams_tenant_id: config.teams_tenant_id,
        teams_default_channel: config.teams_default_channel,
        oauth_redirect_port: config.oauth_redirect_port,
        discussions: config.discussions,
    }
}

/// Build the `BackendEvent` reply for `FrontendEvent::GetSystemSettings`.
pub fn get_event(path: &Path) -> BackendEvent {
    match read_settings(path) {
        Ok(snapshot) => BackendEvent::SystemSettings {
            language: snapshot.language,
            auto_apply_updates: snapshot.auto_apply_updates,
            codex_trust_managed_hooks: snapshot.codex_trust_managed_hooks,
            board_provider: Some(snapshot.board_provider),
            agent_resource: Some(AgentResourceSettings::from_config(&snapshot.agent_resource)),
            works_preview_lines: Some(snapshot.works_preview_lines),
        },
        Err(err) => BackendEvent::SystemSettingsError {
            message: err.to_string(),
        },
    }
}

/// Build the `BackendEvent` reply for `FrontendEvent::UpdateSystemSettings`.
pub fn update_event(
    path: &Path,
    language: String,
    codex_trust_managed_hooks: Option<bool>,
    board_provider: Option<String>,
    agent_resource: Option<AgentResourceSettings>,
    works_preview_lines: Option<u32>,
) -> BackendEvent {
    let agent_resource = match agent_resource
        .as_ref()
        .map(AgentResourceSettings::to_config)
    {
        Some(Ok(config)) => Some(config),
        Some(Err(message)) => {
            return BackendEvent::SystemSettingsError {
                message: SystemSettingsError::InvalidAgentResource(message).to_string(),
            }
        }
        None => None,
    };
    match write_settings(
        path,
        &language,
        codex_trust_managed_hooks,
        board_provider.as_deref(),
        agent_resource.as_ref(),
        works_preview_lines,
    ) {
        Ok(snapshot) => BackendEvent::SystemSettingsUpdated {
            language: snapshot.language,
            auto_apply_updates: snapshot.auto_apply_updates,
            codex_trust_managed_hooks: snapshot.codex_trust_managed_hooks,
            board_provider: Some(snapshot.board_provider),
            agent_resource: Some(AgentResourceSettings::from_config(&snapshot.agent_resource)),
            works_preview_lines: Some(snapshot.works_preview_lines),
        },
        Err(err) => BackendEvent::SystemSettingsError {
            message: err.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validate_accepts_canonical_values() {
        assert_eq!(validate_language("auto").unwrap(), "auto");
        assert_eq!(validate_language("en").unwrap(), "en");
        assert_eq!(validate_language("ja").unwrap(), "ja");
    }

    #[test]
    fn validate_normalizes_case_and_whitespace() {
        assert_eq!(validate_language(" JA ").unwrap(), "ja");
        assert_eq!(validate_language("Auto").unwrap(), "auto");
    }

    #[test]
    fn validate_rejects_unknown_values() {
        assert!(validate_language("zh").is_err());
        assert!(validate_language("").is_err());
        assert!(validate_language("english").is_err());
    }

    #[test]
    fn read_language_returns_auto_when_config_missing() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        assert_eq!(read_language(&path).unwrap(), "auto");
    }

    #[test]
    fn works_preview_lines_reads_legacy_defaults_and_saved_values() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        assert_eq!(
            serde_json::to_value(get_event(&path)).unwrap()["works_preview_lines"],
            3
        );
        for lines in [3, 7, 10] {
            std::fs::write(&path, format!("works_preview_lines = {lines}\n")).unwrap();
            assert_eq!(
                serde_json::to_value(get_event(&path)).unwrap()["works_preview_lines"],
                lines
            );
        }
        std::fs::write(&path, "works_preview_lines = 11\n").unwrap();
        assert_eq!(
            serde_json::to_value(get_event(&path)).unwrap()["works_preview_lines"],
            3
        );
    }

    #[test]
    fn works_preview_lines_wire_rejects_non_integer_values() {
        let legacy: crate::protocol::FrontendEvent =
            serde_json::from_str(r#"{"kind":"update_system_settings","language":"en"}"#).unwrap();
        assert!(matches!(
            legacy,
            crate::protocol::FrontendEvent::UpdateSystemSettings {
                works_preview_lines: None,
                ..
            }
        ));
        let current: crate::protocol::FrontendEvent = serde_json::from_str(
            r#"{"kind":"update_system_settings","language":"en","works_preview_lines":7}"#,
        )
        .unwrap();
        assert!(matches!(
            current,
            crate::protocol::FrontendEvent::UpdateSystemSettings {
                works_preview_lines: Some(7),
                ..
            }
        ));
        for value in [
            serde_json::json!(-1),
            serde_json::json!(3.5),
            serde_json::json!("7"),
        ] {
            assert!(serde_json::from_value::<crate::protocol::FrontendEvent>(serde_json::json!({
                "kind": "update_system_settings", "language": "en", "works_preview_lines": value,
            })).is_err(), "invalid preview line count: {value}");
        }
    }

    #[test]
    fn works_preview_lines_updates_validate_before_writing_and_preserve_on_omission() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        for lines in [3, 7, 10] {
            let saved = update_event(&path, "ja".to_string(), None, None, None, Some(lines));
            assert_eq!(
                serde_json::to_value(saved).unwrap()["works_preview_lines"],
                lines
            );
            assert_eq!(
                serde_json::to_value(get_event(&path)).unwrap()["works_preview_lines"],
                lines
            );
        }
        let saved_bytes = std::fs::read(&path).unwrap();
        for lines in [0, 2, 11] {
            let error = update_event(&path, "en".to_string(), None, None, None, Some(lines));
            assert!(
                matches!(error, BackendEvent::SystemSettingsError { message } if message.contains("3 to 10"))
            );
            assert_eq!(std::fs::read(&path).unwrap(), saved_bytes);
        }
        let preserved = update_event(&path, "en".to_string(), None, None, None, None);
        assert_eq!(
            serde_json::to_value(preserved).unwrap()["works_preview_lines"],
            10
        );
        assert_eq!(read_language(&path).unwrap(), "en");
    }

    #[test]
    fn write_then_read_roundtrip() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");

        let written = write_language(&path, "ja").unwrap();
        assert_eq!(written, "ja");
        assert_eq!(read_language(&path).unwrap(), "ja");

        let written = write_language(&path, "EN").unwrap();
        assert_eq!(written, "en");
        assert_eq!(read_language(&path).unwrap(), "en");
    }

    #[test]
    fn write_preserves_other_settings_fields() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");

        let original = Settings {
            default_base_branch: "develop".to_string(),
            protected_branches: vec!["main".to_string(), "release".to_string()],
            ..Default::default()
        };
        original.save(&path).unwrap();

        write_language(&path, "ja").unwrap();

        let reloaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(reloaded.default_base_branch, "develop");
        assert_eq!(reloaded.protected_branches, vec!["main", "release"]);
        assert_eq!(reloaded.ai.language.as_deref(), Some("ja"));
    }

    #[test]
    fn read_and_write_codex_hook_trust_false_only_opt_out() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");

        let snapshot = read_settings(&path).unwrap();
        assert_eq!(
            snapshot.codex_trust_managed_hooks,
            Some(true),
            "missing config should render System Settings as enabled by default"
        );

        let snapshot = write_settings(&path, "en", Some(false), None, None, None).unwrap();
        assert_eq!(snapshot.language, "en");
        assert_eq!(snapshot.codex_trust_managed_hooks, Some(false));

        let reloaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(reloaded.agent.codex_trust_managed_hooks, Some(false));
    }

    #[test]
    fn update_event_returns_updated_on_success() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let event = update_event(&path, "ja".to_string(), Some(true), None, None, None);
        match event {
            BackendEvent::SystemSettingsUpdated {
                language,
                codex_trust_managed_hooks,
                ..
            } => {
                assert_eq!(language, "ja");
                assert_eq!(codex_trust_managed_hooks, Some(true));
            }
            other => panic!("expected SystemSettingsUpdated, got {other:?}"),
        }
    }

    #[test]
    fn update_event_returns_error_for_invalid_language() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let event = update_event(&path, "zh".to_string(), None, None, None, None);
        match event {
            BackendEvent::SystemSettingsError { message } => {
                assert!(message.contains("invalid language"));
            }
            other => panic!("expected SystemSettingsError, got {other:?}"),
        }
    }

    #[test]
    fn get_event_returns_current_language() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        write_language(&path, "ja").unwrap();
        let event = get_event(&path);
        match event {
            BackendEvent::SystemSettings {
                language,
                codex_trust_managed_hooks,
                ..
            } => {
                assert_eq!(language, "ja");
                assert_eq!(codex_trust_managed_hooks, Some(true));
            }
            other => panic!("expected SystemSettings, got {other:?}"),
        }
    }

    /// board-remote-discussion-sync FR-018: the choice is gone, the file is not.
    #[test]
    fn slack_and_teams_cannot_be_chosen_and_a_saved_choice_stays_in_the_file() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        assert_eq!(read_settings(&path).unwrap().board_provider, "local");

        std::fs::write(&path, "[board]\nprovider = \"slack\"\n").unwrap();
        assert_eq!(read_settings(&path).unwrap().board_provider, "local");
        for removed in ["SLACK", "teams"] {
            let error = write_settings(&path, "ja", None, Some(removed), None, None).unwrap_err();
            assert!(
                error.to_string().contains("no longer a Board source"),
                "{error}"
            );
        }
        // A screen sends back what it was shown, next to what it changes.
        let snapshot = write_settings(&path, "ja", None, Some("local"), None, None).unwrap();
        assert_eq!(snapshot.board_provider, "local");
        assert_eq!(snapshot.language, "ja");
        assert_eq!(
            Settings::load_from_path(&path).unwrap().board.provider,
            BoardProviderKind::Slack
        );
        assert!(validate_board_provider("discord").is_err());
        assert_eq!(validate_board_provider(" Local ").unwrap().0, "local");
    }

    #[test]
    fn write_slack_provider_config_routes_secret_to_store_not_config() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let creds = tempdir().unwrap();

        let snapshot = write_board_provider_config_in(
            &path,
            creds.path(),
            "slack",
            Some("2389371082.11261832736740".to_string()),
            Some("C0B74NMMALX".to_string()),
            None,
            Some("super-secret".to_string()),
        )
        .unwrap();

        assert_eq!(
            snapshot.slack_client_id.as_deref(),
            Some("2389371082.11261832736740")
        );
        assert_eq!(
            snapshot.slack_default_channel.as_deref(),
            Some("C0B74NMMALX")
        );
        assert!(snapshot.slack_has_secret);

        // Non-secret fields persisted to config.toml.
        let reloaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(
            reloaded.board.slack.client_id.as_deref(),
            Some("2389371082.11261832736740")
        );
        // Secret never written to config.toml; lives only in the store.
        let toml_text = std::fs::read_to_string(&path).unwrap();
        assert!(!toml_text.contains("super-secret"));
        assert_eq!(
            token_store::load_secret_in(creds.path(), "slack")
                .unwrap()
                .as_deref(),
            Some("super-secret")
        );
    }

    #[test]
    fn write_provider_config_empty_secret_clears_store() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let creds = tempdir().unwrap();

        write_board_provider_config_in(
            &path,
            creds.path(),
            "slack",
            None,
            None,
            None,
            Some("seed".to_string()),
        )
        .unwrap();
        assert!(
            read_board_provider_config_in(&path, creds.path())
                .unwrap()
                .slack_has_secret
        );

        // Explicit empty secret clears it; None would leave it untouched.
        let snapshot = write_board_provider_config_in(
            &path,
            creds.path(),
            "slack",
            None,
            None,
            None,
            Some("   ".to_string()),
        )
        .unwrap();
        assert!(!snapshot.slack_has_secret);
    }

    #[test]
    fn write_teams_provider_config_persists_tenant_and_channel() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let creds = tempdir().unwrap();

        let snapshot = write_board_provider_config_in(
            &path,
            creds.path(),
            "teams",
            Some("app-123".to_string()),
            Some("team/chan".to_string()),
            Some("tenant-xyz".to_string()),
            None,
        )
        .unwrap();
        assert_eq!(snapshot.teams_client_id.as_deref(), Some("app-123"));
        assert_eq!(snapshot.teams_tenant_id.as_deref(), Some("tenant-xyz"));
        assert_eq!(snapshot.teams_default_channel.as_deref(), Some("team/chan"));

        let reloaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(
            reloaded.board.teams.tenant_id.as_deref(),
            Some("tenant-xyz")
        );
    }

    #[test]
    fn board_discussions_switch_roundtrips_and_leaves_the_rest_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let read = || {
            read_board_provider_config_in(&path, dir.path())
                .unwrap()
                .discussions
        };
        assert!(!read().enabled);
        write_oauth_redirect_port(&path, 9123).unwrap();
        write_board_discussions(&path, Some(true), Some(" Ideas ".into())).unwrap();
        assert!(read().enabled);
        assert_eq!(read().category, "Ideas");
        write_board_discussions(&path, None, Some(" ".into())).unwrap();
        assert!(read().enabled);
        assert_eq!(read().category, "General");
        assert_eq!(
            read_board_provider_config_in(&path, dir.path())
                .unwrap()
                .oauth_redirect_port,
            9123
        );
    }

    #[test]
    fn oauth_redirect_port_defaults_and_roundtrips() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let creds = tempdir().unwrap();

        // Missing config → default 8765.
        assert_eq!(
            read_board_provider_config_in(&path, creds.path())
                .unwrap()
                .oauth_redirect_port,
            8765
        );

        // Persist a custom port and read it back.
        assert_eq!(write_oauth_redirect_port(&path, 9123).unwrap(), 9123);
        assert_eq!(
            read_board_provider_config_in(&path, creds.path())
                .unwrap()
                .oauth_redirect_port,
            9123
        );

        // 0 resets to the default.
        assert_eq!(write_oauth_redirect_port(&path, 0).unwrap(), 8765);
        assert_eq!(
            Settings::load_from_path(&path)
                .unwrap()
                .board
                .oauth_redirect_port,
            8765
        );
    }

    #[test]
    fn write_provider_config_rejects_local() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let creds = tempdir().unwrap();
        assert!(write_board_provider_config_in(
            &path,
            creds.path(),
            "local",
            None,
            None,
            None,
            None
        )
        .is_err());
    }

    #[test]
    fn write_provider_config_some_empty_clears_field_none_keeps() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let creds = tempdir().unwrap();

        write_board_provider_config_in(
            &path,
            creds.path(),
            "slack",
            Some("C123".to_string()),
            Some("CHAN".to_string()),
            None,
            None,
        )
        .unwrap();

        // None leaves client_id intact; Some("") clears default_channel.
        let snapshot = write_board_provider_config_in(
            &path,
            creds.path(),
            "slack",
            None,
            Some("".to_string()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(snapshot.slack_client_id.as_deref(), Some("C123"));
        assert_eq!(snapshot.slack_default_channel, None);
    }

    #[test]
    fn read_settings_reports_default_agent_resource_policy_when_config_missing() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let snapshot = read_settings(&path).unwrap();
        assert_eq!(
            snapshot.agent_resource,
            gwt_config::AgentResourceConfig::default()
        );
        assert!(snapshot.agent_resource.enabled);
    }

    #[test]
    fn write_settings_persists_agent_resource_policy_and_partial_updates_preserve_it() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let resource = gwt_config::AgentResourceConfig {
            enabled: true,
            preset: gwt_config::AgentResourcePreset::Custom,
            priority: gwt_config::AgentProcessPriority::Idle,
            cpu_limit_percent: Some(40),
            build_jobs: Some(2),
        };

        let snapshot = write_settings(&path, "en", None, None, Some(&resource), None).unwrap();
        assert_eq!(snapshot.agent_resource, resource);
        assert_eq!(read_settings(&path).unwrap().agent_resource, resource);

        let snapshot = write_settings(&path, "ja", None, None, None, None).unwrap();
        assert_eq!(snapshot.language, "ja");
        assert_eq!(snapshot.agent_resource, resource);
        let reloaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(reloaded.agent.resource, resource);
    }

    #[test]
    fn write_settings_rejects_invalid_agent_resource_before_persisting() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        write_settings(&path, "ja", None, None, None, None).unwrap();

        let invalid = gwt_config::AgentResourceConfig {
            preset: gwt_config::AgentResourcePreset::Custom,
            cpu_limit_percent: Some(0),
            ..gwt_config::AgentResourceConfig::default()
        };
        let error = write_settings(&path, "en", None, None, Some(&invalid), None).unwrap_err();
        assert!(
            matches!(error, SystemSettingsError::InvalidAgentResource(_)),
            "{error}"
        );
        let reloaded = read_settings(&path).unwrap();
        assert_eq!(
            reloaded.language, "ja",
            "invalid update must not half-write"
        );
        assert_eq!(
            reloaded.agent_resource,
            gwt_config::AgentResourceConfig::default()
        );
    }

    #[test]
    fn agent_resource_wire_shape_roundtrips_and_rejects_unknown_priority() {
        use crate::protocol::{AgentResourceSettings, FrontendEvent};

        let legacy: FrontendEvent =
            serde_json::from_str(r#"{"kind":"update_system_settings","language":"en"}"#).unwrap();
        assert!(matches!(
            legacy,
            FrontendEvent::UpdateSystemSettings {
                agent_resource: None,
                ..
            }
        ));

        let event: FrontendEvent = serde_json::from_str(
            r#"{"kind":"update_system_settings","language":"en","agent_resource":{"enabled":true,"preset":"custom","priority":"idle","cpu_limit_percent":null,"build_jobs":3}}"#,
        )
        .unwrap();
        let FrontendEvent::UpdateSystemSettings {
            agent_resource: Some(wire),
            ..
        } = event
        else {
            panic!("expected agent_resource");
        };
        let config = wire.to_config().unwrap();
        assert_eq!(config.preset, gwt_config::AgentResourcePreset::Custom);
        assert_eq!(config.priority, gwt_config::AgentProcessPriority::Idle);
        assert_eq!(config.cpu_limit_percent, None);
        assert_eq!(config.build_jobs, Some(3));
        assert_eq!(AgentResourceSettings::from_config(&config), wire);

        let unknown = AgentResourceSettings {
            enabled: true,
            preset: "automatic".to_string(),
            priority: "realtime".to_string(),
            cpu_limit_percent: None,
            build_jobs: None,
        };
        assert!(unknown.to_config().is_err());
        let unknown_preset = AgentResourceSettings {
            enabled: true,
            preset: "turbo".to_string(),
            priority: "below-normal".to_string(),
            cpu_limit_percent: None,
            build_jobs: None,
        };
        assert!(unknown_preset.to_config().is_err());

        let reply = get_event(&tempdir().unwrap().path().join("config.toml"));
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(
            json["agent_resource"]["enabled"],
            serde_json::Value::Bool(true)
        );
        assert_eq!(json["agent_resource"]["preset"], "automatic");
        assert_eq!(json["agent_resource"]["priority"], "below-normal");
        assert!(json["agent_resource"]["cpu_limit_percent"].is_null());
        assert!(json["agent_resource"]["build_jobs"].is_null());
    }

    /// Two saves at once: the later one must not write back what it read before
    /// the earlier one finished.
    #[test]
    fn board_settings_are_saved_on_top_of_a_save_that_was_under_way() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "debug = false\n").unwrap();
        let credentials = dir.path().join("credentials");
        let saves: [&(dyn Fn(&Path) + Sync); 3] = [
            &|path| {
                write_oauth_redirect_port(path, 9001).unwrap();
            },
            &|path| write_board_discussions(path, Some(true), None).unwrap(),
            &|path| {
                write_board_provider_config_in(
                    path,
                    &credentials,
                    "slack",
                    Some("client".into()),
                    None,
                    None,
                    None,
                )
                .unwrap();
            },
        ];

        for (index, save) in saves.into_iter().enumerate() {
            let language = ["en", "ja", "auto"][index];
            let (loaded_tx, loaded_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            std::thread::scope(|scope| {
                let path = path.as_path();
                scope.spawn(move || {
                    Settings::update_at_path(path, |settings| {
                        loaded_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        settings.ai.language = Some(language.into());
                        Ok(())
                    })
                    .unwrap();
                });
                loaded_rx.recv().unwrap();
                let (started_tx, started_rx) = std::sync::mpsc::channel();
                scope.spawn(move || {
                    started_tx.send(()).unwrap();
                    save(path);
                });
                started_rx.recv().unwrap();
                // Gives a save that reads outside the lock time to do so. The
                // assertions hold for the locked one however long this takes.
                // test-hygiene: allow-short-duration Only widens the window an unlocked save would use; the locked one passes at any length.
                std::thread::sleep(std::time::Duration::from_millis(50));
                release_tx.send(()).unwrap();
            });
            assert_eq!(
                Settings::load_from_path(&path)
                    .unwrap()
                    .ai
                    .language
                    .as_deref(),
                Some(language)
            );
        }

        let settings = Settings::load_from_path(&path).unwrap();
        assert_eq!(settings.board.oauth_redirect_port, 9001);
        assert!(settings.board.discussions.enabled);
        assert_eq!(settings.board.slack.client_id.as_deref(), Some("client"));
    }
}
