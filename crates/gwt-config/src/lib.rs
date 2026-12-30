//! Configuration management for Git Worktree Manager.
//!
//! Provides typed configuration structs backed by TOML files with
//! atomic writes and sensible defaults.

pub mod agent_config;
pub mod ai_settings;
pub mod atomic;
pub mod board_config;
pub mod build_artifact_gc_config;
pub mod developer_mode_config;
pub mod env;
pub mod error;
pub mod github_budget_config;
pub mod home;
pub mod locale;
pub mod notifications_config;
pub mod profile;
mod screen_language;
pub mod settings;
pub mod task_sharing_config;
pub mod team_config;
pub mod usage_config;
pub mod voice_config;
pub mod work_history_config;
pub mod worktree_cleanup_config;

pub use agent_config::{
    AgentConfig, AgentProcessPriority, AgentResourceConfig, AgentResourceConfigError,
    AgentResourcePreset,
};
pub use ai_settings::AISettings;
pub use board_config::{
    BoardConfig, BoardDiscussionsConfig, BoardProviderKind, ProjectBoardConfig, SlackConfig,
    TeamsConfig, DEFAULT_OAUTH_REDIRECT_PORT, PROJECT_BOARD_FILE,
};
pub use build_artifact_gc_config::BuildArtifactGcConfig;
pub use developer_mode_config::{DeveloperCaptureScope, DeveloperModeConfig};
pub use error::{ConfigError, Result};
pub use github_budget_config::GitHubBudgetConfig;
pub use locale::{
    detect_user_locale, detect_user_locale_from, detect_user_locale_from_env_and_system,
};
pub use notifications_config::{NotificationsConfig, QuietHours};
pub use profile::{Profile, ProfilesConfig};
pub use screen_language::ScreenLanguage;
pub use settings::{OpenScreen, PerfBudgetOverrides, PerfConfig, ServerConfig, Settings};
pub use task_sharing_config::TaskSharingConfig;
pub use team_config::TeamConfig;
pub use usage_config::UsageConfig;
pub use voice_config::VoiceConfig;
pub use work_history_config::{WorkHistoryConfig, WorkHistoryEngine};
pub use worktree_cleanup_config::{WorktreeCleanupConfig, WorktreeCleanupMode};
