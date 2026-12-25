//! Board provider configuration (SPEC-2959 / SPEC-2963).
//!
//! Selects which backend serves the coordination Board. `local` is the default;
//! `slack` and `teams` are implemented remote providers (SPEC-2963). The global
//! `[board]` block holds org/app-wide settings (OAuth `client_id`, Teams
//! `tenant_id`, redirect port) and the fallback defaults; per-project overrides
//! (provider / channel / tenant) live in [`ProjectBoardConfig`], persisted as a
//! git-tracked `<repo>/.gwt/work/board.toml` so each project routes to its own
//! channel (SPEC-2963 FR-025..FR-032).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

/// Which backend serves the Board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BoardProviderKind {
    /// Filesystem-backed local provider (offline, default).
    #[default]
    Local,
    /// Slack-backed provider (not yet implemented — falls back to local).
    Slack,
    /// Microsoft Teams-backed provider (not yet implemented — falls back to local).
    Teams,
}

impl BoardProviderKind {
    /// Canonical lowercase identifier used in config and protocol payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            BoardProviderKind::Local => "local",
            BoardProviderKind::Slack => "slack",
            BoardProviderKind::Teams => "teams",
        }
    }

    /// Whether a real adapter exists for this provider today. Only `local`
    /// is implemented; the others resolve to `local` at runtime (FR-004).
    pub fn is_implemented(self) -> bool {
        matches!(self, BoardProviderKind::Local)
    }
}

impl<'de> Deserialize<'de> for BoardProviderKind {
    /// Unknown or missing values fall back to `local` (FR-004) so a stray
    /// config value never breaks Board loading.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "slack" => BoardProviderKind::Slack,
            "teams" => BoardProviderKind::Teams,
            _ => BoardProviderKind::Local,
        })
    }
}

/// Non-secret Slack provider settings (SPEC-2963). OAuth tokens and any
/// client secret live in the token store, never in `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct SlackConfig {
    /// OAuth client id (non-secret).
    pub client_id: Option<String>,
    /// Channel id used when a Work has no explicit mapping.
    pub default_channel: Option<String>,
    /// `workspace_id` → Slack channel id mapping (FR-007).
    pub channel_map: BTreeMap<String, String>,
}

/// Non-secret Microsoft Teams provider settings (SPEC-2963).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct TeamsConfig {
    /// OAuth client (application) id (non-secret).
    pub client_id: Option<String>,
    /// Entra tenant id (or `organizations` / `common`).
    pub tenant_id: Option<String>,
    /// Default `team_id/channel_id` target when a Work has no mapping.
    pub default_channel: Option<String>,
    /// `workspace_id` → `team_id/channel_id` mapping (FR-007).
    pub channel_map: BTreeMap<String, String>,
}

/// File name of the per-project Board config under `<repo>/.gwt/work/`.
pub const PROJECT_BOARD_FILE: &str = "board.toml";

/// Explicit opt-in to best-effort GitHub Discussion mirroring (SPEC-4833).
/// Authentication remains machine-local through the existing GitHub client.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubDiscussionConfig {
    pub owner: String,
    pub repo: String,
    /// Legacy aggregate binding; new delivery is keyed by Board root ID.
    #[serde(default)]
    pub number: u64,
    #[serde(default = "default_discussion_category")]
    pub category: String,
}

fn default_discussion_category() -> String {
    "General".into()
}

/// Per-project Board provider override (SPEC-2963 FR-025..FR-032).
///
/// Persisted as a git-tracked `<repo>/.gwt/work/board.toml`, so the channel
/// binding and provider choice travel with the repo and are shared by the whole
/// team / every machine / every agent. Absent fields inherit the global
/// `[board]` config (precedence: project board.toml → global `[board]` →
/// local). Tokens are **never** stored here — they live machine-local in the
/// token store, keyed by tenant (FR-029).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct ProjectBoardConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_discussion: Option<GitHubDiscussionConfig>,
    /// Per-project provider. `None` inherits the global provider (FR-028/FR-031).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<BoardProviderKind>,
    /// Channel this project's Board posts/reads use (Slack channel id, or Teams
    /// `team_id/channel_id`). `None` inherits the global default channel
    /// (FR-025/FR-027).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Tenant the channel belongs to (Slack `team_id` / Teams `tenant_id`), used
    /// to key the machine-local OAuth token so projects in different tenants
    /// authenticate independently (FR-029).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
}

impl ProjectBoardConfig {
    /// Load `<work_dir>/board.toml`. A missing or unparseable file yields the
    /// empty config (inherit global), mirroring `Settings::load`'s
    /// default-on-error behaviour so a stray file never breaks Board loading.
    pub fn load_from_work_dir(work_dir: &Path) -> Self {
        Self::try_load_from_work_dir(work_dir).unwrap_or_else(|error| {
            tracing::warn!(
                path = %work_dir.join(PROJECT_BOARD_FILE).display(),
                %error,
                "project Board config is unreadable; the global settings apply"
            );
            Self::default()
        })
    }

    /// Like [`Self::load_from_work_dir`], but a file that is there and cannot be
    /// read is an error. For callers that write the result back: an empty
    /// config in its place would erase what the file holds.
    pub fn try_load_from_work_dir(work_dir: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(work_dir.join(PROJECT_BOARD_FILE)) {
            Ok(raw) => toml::from_str(&raw)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// Persist to `<work_dir>/board.toml`, creating the directory if needed.
    /// An empty config (everything inherits global) removes any existing file
    /// instead of leaving an empty `board.toml` behind, so "inherit global"
    /// never commits noise to the repo.
    pub fn save_to_work_dir(&self, work_dir: &Path) -> std::io::Result<()> {
        let path = work_dir.join(PROJECT_BOARD_FILE);
        if self.is_empty() {
            return match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err),
            };
        }
        std::fs::create_dir_all(work_dir)?;
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, body)
    }

    /// Whether the project sets nothing (so the global config fully applies).
    pub fn is_empty(&self) -> bool {
        self.provider.is_none()
            && self.channel.is_none()
            && self.tenant.is_none()
            && self.github_discussion.is_none()
    }
}

/// Default fixed loopback port for the OAuth redirect callback (SPEC-2963).
/// OAuth providers require the redirect_uri to exactly match a pre-registered
/// URL, so the callback must use a stable port rather than the embedded
/// server's ephemeral port.
pub const DEFAULT_OAUTH_REDIRECT_PORT: u16 = 8765;

fn default_oauth_redirect_port() -> u16 {
    DEFAULT_OAUTH_REDIRECT_PORT
}

/// Canonical Board on GitHub Discussions, `[board.discussions]`.
///
/// Off by default while it is being rolled out. Which repository holds a
/// Board is not configurable: it is the project's own
/// (board-threading-and-providers FR-027).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct BoardDiscussionsConfig {
    pub enabled: bool,
    /// Discussion category, by name or id.
    pub category: String,
}

impl Default for BoardDiscussionsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            category: default_discussion_category(),
        }
    }
}

/// Board configuration block, persisted under `[board]` in `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BoardConfig {
    /// Selected Board provider. Defaults to `local`.
    pub provider: BoardProviderKind,
    /// Canonical Board on the project's GitHub Discussions.
    pub discussions: BoardDiscussionsConfig,
    /// Non-secret Slack settings (SPEC-2963).
    pub slack: SlackConfig,
    /// Non-secret Teams settings (SPEC-2963).
    pub teams: TeamsConfig,
    /// Fixed loopback port for the OAuth redirect callback. The sign-in
    /// redirect_uri is `http://127.0.0.1:<port>/oauth/callback` and must match
    /// the redirect URL registered in the Slack/Teams app. Defaults to 8765;
    /// configurable from Settings so a user whose 8765 is busy can pick
    /// another port (and register the matching URL).
    #[serde(default = "default_oauth_redirect_port")]
    pub oauth_redirect_port: u16,
}

impl Default for BoardConfig {
    fn default() -> Self {
        Self {
            provider: BoardProviderKind::default(),
            discussions: BoardDiscussionsConfig::default(),
            slack: SlackConfig::default(),
            teams: TeamsConfig::default(),
            oauth_redirect_port: default_oauth_redirect_port(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_sharing_needs_no_precreated_discussion_and_roundtrips_category() {
        let raw = "[github_discussion]\nowner = 'example'\nrepo = 'project'\n";
        let config: ProjectBoardConfig = toml::from_str(raw).unwrap();
        let binding = config.github_discussion.as_ref().unwrap();
        assert_eq!(binding.number, 0);
        // The serialized default is part of the user-visible configuration contract.
        let value: toml::Value = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(
            value["github_discussion"]["category"].as_str(),
            Some("General")
        );
        let custom: ProjectBoardConfig =
            toml::from_str(&format!("{raw}category = 'Announcements'\n")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        custom.save_to_work_dir(dir.path()).unwrap();
        assert_eq!(ProjectBoardConfig::load_from_work_dir(dir.path()), custom);
    }

    #[test]
    fn canonical_discussions_stay_off_until_asked_for() {
        assert!(!BoardConfig::default().discussions.enabled);
        let old: BoardConfig = toml::from_str("provider = 'local'").unwrap();
        assert!(!old.discussions.enabled);
        assert_eq!(old.discussions.category, "General");
        let on: BoardConfig = toml::from_str("[discussions]\nenabled = true\n").unwrap();
        assert!(on.discussions.enabled);
        let back: BoardConfig = toml::from_str(&toml::to_string(&on).unwrap()).unwrap();
        assert_eq!(back.discussions, on.discussions);
    }

    #[test]
    fn default_provider_is_local() {
        assert_eq!(BoardConfig::default().provider, BoardProviderKind::Local);
    }

    #[test]
    fn default_oauth_redirect_port_is_8765() {
        assert_eq!(BoardConfig::default().oauth_redirect_port, 8765);
        // Missing from a partial [board] table still defaults to 8765.
        let cfg: BoardConfig = toml::from_str("provider = \"slack\"").unwrap();
        assert_eq!(cfg.oauth_redirect_port, 8765);
    }

    #[test]
    fn oauth_redirect_port_roundtrips_when_customized() {
        let cfg = BoardConfig {
            oauth_redirect_port: 9123,
            ..Default::default()
        };
        let serialized = toml::to_string(&cfg).unwrap();
        let restored: BoardConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(restored.oauth_redirect_port, 9123);
    }

    #[test]
    fn unknown_provider_falls_back_to_local() {
        let cfg: BoardConfig = toml::from_str("provider = \"discord\"").unwrap();
        assert_eq!(cfg.provider, BoardProviderKind::Local);
    }

    #[test]
    fn empty_block_defaults_to_local() {
        let cfg: BoardConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.provider, BoardProviderKind::Local);
    }

    #[test]
    fn provider_roundtrips_through_toml() {
        for kind in [
            BoardProviderKind::Local,
            BoardProviderKind::Slack,
            BoardProviderKind::Teams,
        ] {
            let cfg = BoardConfig {
                provider: kind,
                ..Default::default()
            };
            let serialized = toml::to_string(&cfg).unwrap();
            let restored: BoardConfig = toml::from_str(&serialized).unwrap();
            assert_eq!(restored.provider, kind, "round-trip failed for {kind:?}");
        }
    }

    #[test]
    fn only_local_is_implemented() {
        assert!(BoardProviderKind::Local.is_implemented());
        assert!(!BoardProviderKind::Slack.is_implemented());
        assert!(!BoardProviderKind::Teams.is_implemented());
    }

    #[test]
    fn board_config_defaults_have_empty_remote_settings() {
        let cfg = BoardConfig::default();
        assert!(cfg.slack.client_id.is_none());
        assert!(cfg.slack.channel_map.is_empty());
        assert!(cfg.teams.client_id.is_none());
        assert!(cfg.teams.channel_map.is_empty());
    }

    #[test]
    fn board_config_carries_slack_teams_non_secret_settings() {
        let toml_src = r#"
provider = "slack"

[slack]
client_id = "C123"
default_channel = "CHGEN"
channel_map = { "ws-a" = "CH-A" }

[teams]
client_id = "T123"
tenant_id = "tenant-1"
"#;
        let cfg: BoardConfig = toml::from_str(toml_src).unwrap();
        assert_eq!(cfg.provider, BoardProviderKind::Slack);
        assert_eq!(cfg.slack.client_id.as_deref(), Some("C123"));
        assert_eq!(cfg.slack.default_channel.as_deref(), Some("CHGEN"));
        assert_eq!(
            cfg.slack.channel_map.get("ws-a").map(String::as_str),
            Some("CH-A"),
        );
        assert_eq!(cfg.teams.client_id.as_deref(), Some("T123"));
        assert_eq!(cfg.teams.tenant_id.as_deref(), Some("tenant-1"));

        // Round-trip preserves the non-secret settings.
        let serialized = toml::to_string(&cfg).unwrap();
        let restored: BoardConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(restored.slack, cfg.slack);
        assert_eq!(restored.teams, cfg.teams);
    }

    #[test]
    fn project_board_config_missing_file_is_empty_inherit_global() {
        // FR-031: a repo with no board.toml inherits the global config.
        let dir = tempfile::tempdir().unwrap();
        let cfg = ProjectBoardConfig::load_from_work_dir(dir.path());
        assert!(cfg.is_empty());
        assert!(cfg.provider.is_none());
        assert!(cfg.channel.is_none());
        assert!(cfg.tenant.is_none());
    }

    #[test]
    fn project_board_config_preserves_discussion_binding_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let raw = "[github_discussion]\nowner = \"example\"\nrepo = \"project\"\nnumber = 42\n";
        std::fs::write(dir.path().join(PROJECT_BOARD_FILE), raw).unwrap();
        let cfg = ProjectBoardConfig::load_from_work_dir(dir.path());
        cfg.save_to_work_dir(dir.path()).unwrap();
        let saved = std::fs::read_to_string(dir.path().join(PROJECT_BOARD_FILE)).unwrap();
        assert!(saved.contains("[github_discussion]"));
        assert!(saved.contains("number = 42"));
    }

    #[test]
    fn project_board_config_roundtrips_through_work_dir() {
        // FR-025: provider + channel + tenant persist to <repo>/.gwt/work/board.toml.
        let dir = tempfile::tempdir().unwrap();
        let cfg = ProjectBoardConfig {
            provider: Some(BoardProviderKind::Slack),
            channel: Some("C-PROJ-A".to_string()),
            tenant: Some("T-ACME".to_string()),
            ..Default::default()
        };
        cfg.save_to_work_dir(dir.path()).unwrap();
        assert!(dir.path().join(PROJECT_BOARD_FILE).exists());
        let restored = ProjectBoardConfig::load_from_work_dir(dir.path());
        assert_eq!(restored, cfg);
        assert!(!restored.is_empty());
    }

    #[test]
    fn project_board_config_partial_only_channel() {
        // Absent provider/tenant stay None so they inherit global.
        let toml_src = "channel = \"C-ONLY\"\n";
        let cfg: ProjectBoardConfig = toml::from_str(toml_src).unwrap();
        assert_eq!(cfg.channel.as_deref(), Some("C-ONLY"));
        assert!(cfg.provider.is_none());
        assert!(cfg.tenant.is_none());
    }

    #[test]
    fn project_board_config_per_project_provider_kinds() {
        // FR-028: each project can pick a different provider kind.
        for kind in [
            BoardProviderKind::Local,
            BoardProviderKind::Slack,
            BoardProviderKind::Teams,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let cfg = ProjectBoardConfig {
                provider: Some(kind),
                ..Default::default()
            };
            cfg.save_to_work_dir(dir.path()).unwrap();
            let restored = ProjectBoardConfig::load_from_work_dir(dir.path());
            assert_eq!(
                restored.provider,
                Some(kind),
                "round-trip failed for {kind:?}"
            );
        }
    }

    #[test]
    fn project_board_config_unparseable_falls_back_to_empty() {
        // A stray/corrupt board.toml never breaks Board loading (inherit global).
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PROJECT_BOARD_FILE), "this is = not [valid").unwrap();
        let cfg = ProjectBoardConfig::load_from_work_dir(dir.path());
        assert!(cfg.is_empty());
    }

    #[test]
    fn project_board_config_empty_save_removes_file() {
        // "Inherit global" (empty) must not leave a stray empty board.toml.
        let dir = tempfile::tempdir().unwrap();
        ProjectBoardConfig {
            provider: Some(BoardProviderKind::Slack),
            channel: Some("C".into()),
            ..Default::default()
        }
        .save_to_work_dir(dir.path())
        .unwrap();
        assert!(dir.path().join(PROJECT_BOARD_FILE).exists());

        ProjectBoardConfig::default()
            .save_to_work_dir(dir.path())
            .unwrap();
        assert!(!dir.path().join(PROJECT_BOARD_FILE).exists());
        // Idempotent when already absent.
        ProjectBoardConfig::default()
            .save_to_work_dir(dir.path())
            .unwrap();
    }
}
