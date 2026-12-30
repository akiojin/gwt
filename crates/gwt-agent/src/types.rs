//! Core agent types for identification, display, and status tracking.

use serde::{Deserialize, Serialize};

/// Identifies a coding agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value")]
pub enum AgentId {
    ClaudeCode,
    Codex,
    GrokBuild,
    Antigravity,
    OpenCode,
    OpenClaw,
    Hermes,
    Copilot,
    MuseCode,
    QwenCode,
    ZCode,
    Custom(String),
}

impl AgentId {
    /// Canonical command name used to invoke this agent.
    pub fn command(&self) -> &str {
        self.builtin_descriptor()
            .map(|descriptor| descriptor.command)
            .unwrap_or_else(|| match self {
                Self::Custom(name) => name,
                _ => unreachable!("all non-custom agents must have descriptors"),
            })
    }

    /// Human-readable display name.
    pub fn display_name(&self) -> &str {
        self.builtin_descriptor()
            .map(|descriptor| descriptor.display_name)
            .unwrap_or_else(|| match self {
                Self::Custom(name) => name,
                _ => unreachable!("all non-custom agents must have descriptors"),
            })
    }

    /// Distribution route declared by the built-in descriptor. Custom agents
    /// have no route: the user already pointed gwt at an executable.
    pub fn distribution(&self) -> DistributionRoute {
        self.builtin_descriptor()
            .map_or(DistributionRoute::None, |descriptor| {
                descriptor.distribution
            })
    }

    /// npm package name when the distribution route is the npm registry.
    pub fn npm_package(&self) -> Option<&'static str> {
        self.distribution().npm_package()
    }

    /// Default UI color for this agent.
    pub fn default_color(&self) -> AgentColor {
        self.builtin_descriptor()
            .map(|descriptor| descriptor.color)
            .unwrap_or(AgentColor::Gray)
    }

    pub fn builtin_descriptor(&self) -> Option<&'static BuiltinAgentDescriptor> {
        known_agent_descriptors().find(|descriptor| descriptor.id == *self)
    }

    /// Why gwt does not start this tool, when it no longer works with it.
    pub fn retired_notice(&self) -> Option<String> {
        RETIRED_AGENT_DESCRIPTORS
            .iter()
            .find(|descriptor| descriptor.id == *self)
            .map(|descriptor| {
                format!(
                    "gwt no longer works with {}. What was done with it stays here. Choose another tool to go on.",
                    descriptor.display_name
                )
            })
    }

    /// Whether this agent's CLI exposes an interactive session picker when its
    /// resume command is invoked without a session id (e.g. `claude --resume`
    /// shows the picker, `codex resume` shows the picker). Used by the Launch
    /// Wizard to gate the Execution Mode `Resume` option.
    ///
    /// SPEC-2014 2026-05-18 amendment FR-C.
    pub fn supports_resume_picker(&self) -> bool {
        matches!(
            self,
            Self::ClaudeCode | Self::Codex | Self::MuseCode | Self::QwenCode
        )
    }

    /// Whether this agent can continue the latest session without an explicit
    /// session id.
    pub fn supports_continue_latest(&self) -> bool {
        matches!(
            self,
            Self::ClaudeCode
                | Self::Codex
                | Self::GrokBuild
                | Self::Antigravity
                | Self::OpenCode
                | Self::Hermes
                | Self::QwenCode
                | Self::ZCode
        )
    }

    /// Whether this agent can resume a specific saved session id.
    pub fn supports_resume_session_id(&self) -> bool {
        matches!(
            self,
            Self::ClaudeCode
                | Self::Codex
                | Self::GrokBuild
                | Self::Antigravity
                | Self::OpenCode
                | Self::OpenClaw
                | Self::Hermes
                | Self::MuseCode
                | Self::QwenCode
                | Self::ZCode
        )
    }

    /// Whether this agent exposes a Fast mode launch setting that can be
    /// enabled before the agent starts.
    ///
    /// SPEC-2014 2026-05-27 amendment: Claude Code supports Fast mode through
    /// session-local settings, while Codex supports it through its service tier
    /// config override.
    pub fn supports_fast_mode(&self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex)
    }

    /// Whether gwt has a verified initial-task argv adapter for Monitor launches.
    /// Unknown/custom CLIs stay out of unattended rotation until one is supplied.
    pub fn supports_monitor_initial_prompt(&self) -> bool {
        matches!(
            self,
            Self::ClaudeCode | Self::Codex | Self::GrokBuild | Self::Antigravity | Self::Hermes
        )
    }

    /// Whether the agent's terminal UI can start with a task already in it.
    ///
    /// Issue #9072: ZCode's only prompt argument, `--prompt`, runs headless and
    /// defaults to `--mode yolo`, so gwt must never use it for a session.
    pub fn accepts_initial_prompt(&self) -> bool {
        !matches!(self, Self::ZCode)
    }

    /// Whether this agent supports selecting an upstream provider at launch
    /// (Hermes `--provider`). SPEC-3152.
    pub fn supports_provider_selection(&self) -> bool {
        matches!(self, Self::Hermes)
    }

    /// Whether this agent supports selecting a named config profile at launch
    /// (Hermes `--profile`). SPEC-3152.
    pub fn supports_profile_selection(&self) -> bool {
        matches!(self, Self::Hermes)
    }

    /// Whether this agent takes a free-text model string rather than a fixed
    /// gwt model list, because the available models are owned by the selected
    /// CLI or provider (Grok Build `--model`, Hermes `--model`, OpenCode
    /// `--model provider/model`, Muse Code and Qwen Code `--model`).
    /// SPEC-1921 T483 / SPEC-3152 / SPEC-3151 FR-008 / Issues #9054, #9072.
    pub fn supports_freetext_model(&self) -> bool {
        matches!(
            self,
            Self::GrokBuild | Self::Hermes | Self::OpenCode | Self::MuseCode | Self::QwenCode
        )
    }

    /// What the operator must know before launching an agent gwt cannot guard.
    ///
    /// Issue #9054: Muse Code publishes its hook events but not the hook
    /// configuration, payload or blocking contract, and it clears the
    /// environment gwt's managed hooks identify a session by. Until that is
    /// measured on the real CLI, gwt writes no hooks for it and says so. Qwen
    /// Code and ZCode document a usable contract, but gwt has not installed or
    /// measured hooks there either.
    pub fn safety_hooks_notice(&self) -> Option<&'static str> {
        match self {
            Self::MuseCode => Some(
                "gwt's safety hooks do not run in Muse Code, so gwt cannot stop dangerous \
                 commands or follow this session's progress. gwt leaves Muse Code's own \
                 approval and sandbox settings unchanged, and does not start Issue work with it.",
            ),
            Self::QwenCode => Some(
                "gwt's safety hooks do not run in Qwen Code, so gwt cannot stop dangerous \
                 commands or follow this session's progress. gwt leaves Qwen Code's own \
                 approval and sandbox settings unchanged, and does not start Issue work with it. \
                 Alibaba Cloud's Coding Plan also forbids automated use.",
            ),
            Self::ZCode => Some(
                "gwt's safety hooks do not run in ZCode, so gwt cannot stop dangerous commands \
                 or follow this session's progress. gwt leaves ZCode's own permission mode \
                 unchanged, and does not start Issue work with it. ZCode has no sandbox of its \
                 own.",
            ),
            _ => None,
        }
    }
}

impl std::fmt::Display for AgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.display_name())
    }
}

/// How gwt obtains an agent executable that is not already on PATH.
///
/// SPEC-3864 FR-001: replaces the former `package_name: Option<&str>`, which
/// could only express "npm or nothing". Only [`DistributionRoute::Npm`]
/// supports a runtime `latest` launch through bunx/npx; every other route is
/// a pre-install type whose install command feeds the wizard's setup
/// affordance instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistributionRoute {
    /// Published on the npm registry: enables `latest` / pinned launches
    /// through bunx/npx and npm version history.
    Npm { package: &'static str },
    /// Installed with Homebrew (`brew install <formula>`).
    Homebrew { formula: &'static str },
    /// Installed as a GitHub CLI extension (`gh extension install <repo>`).
    GhExtension { repository: &'static str },
    /// Command the vendor documents, run through the user's shell.
    Installer {
        shell_command: &'static str,
        /// The same on Windows, where the vendor's script is another one.
        windows_command: &'static str,
    },
    /// No known route; the user installs the executable by hand.
    None,
}

impl DistributionRoute {
    /// npm package name when the route is the npm registry.
    pub fn npm_package(self) -> Option<&'static str> {
        match self {
            Self::Npm { package } => Some(package),
            _ => None,
        }
    }

    /// Whether gwt can fetch and run the newest release at launch time.
    pub fn supports_runtime_latest(self) -> bool {
        self.npm_package().is_some()
    }

    /// Shell command that installs the agent ahead of time. `None` for npm
    /// (runtime `latest` covers it) and for agents without a route.
    pub fn install_shell_command(self) -> Option<String> {
        self.install_shell_command_on(cfg!(windows))
    }

    /// [`Self::install_shell_command`] for the platform named.
    pub fn install_shell_command_on(self, windows: bool) -> Option<String> {
        match self {
            Self::Npm { .. } | Self::None => None,
            Self::Homebrew { formula } => Some(format!("brew install {formula}")),
            Self::GhExtension { repository } => Some(format!("gh extension install {repository}")),
            Self::Installer {
                shell_command,
                windows_command,
            } => Some(
                if windows {
                    windows_command
                } else {
                    shell_command
                }
                .to_string(),
            ),
        }
    }
}

/// Metadata for a built-in coding agent.
///
/// Keep agent identity, presentation, detection, and cache keys in this
/// descriptor so new built-ins do not require synchronized table edits across
/// every consumer.
#[derive(Debug, Clone)]
pub struct BuiltinAgentDescriptor {
    pub id: AgentId,
    pub command: &'static str,
    pub display_name: &'static str,
    /// SPEC-3864 FR-001: how the executable is obtained when not on PATH.
    pub distribution: DistributionRoute,
    /// SPEC-3864 FR-006 / FR-007: subcommand the wizard's setup affordance
    /// appends to the agent command for first-time configuration (e.g.
    /// `auth login`). Empty when the agent has no interactive setup.
    pub setup_args: &'static [&'static str],
    pub color: AgentColor,
    pub aliases: &'static [&'static str],
    pub cache_key: &'static str,
    pub version_flag: &'static str,
    pub version_prefix_args: &'static [&'static str],
}

impl BuiltinAgentDescriptor {
    /// The one command its maker puts first for installing it on this platform
    /// (tools-and-accounts FR-041). `None` when it has none to offer.
    pub fn official_install_command(&self) -> Option<String> {
        self.official_install_command_on(cfg!(windows))
    }

    /// [`Self::official_install_command`] for the platform named.
    pub fn official_install_command_on(&self, windows: bool) -> Option<String> {
        // Tools that are also on npm, where `distribution` reads the newest
        // version from.
        let (unix, on_windows) = match self.id {
            AgentId::ClaudeCode => (
                "curl -fsSL https://claude.ai/install.sh | bash",
                r#"powershell -NoProfile -Command "irm https://claude.ai/install.ps1 | iex""#,
            ),
            AgentId::Codex => (
                "curl -fsSL https://chatgpt.com/codex/install.sh | CODEX_NON_INTERACTIVE=1 sh",
                r#"powershell -NoProfile -ExecutionPolicy ByPass -Command "$env:CODEX_NON_INTERACTIVE=1; irm https://chatgpt.com/codex/install.ps1 | iex""#,
            ),
            AgentId::GrokBuild => (
                "curl -fsSL https://x.ai/cli/install.sh | bash",
                r#"powershell -NoProfile -Command "irm https://x.ai/cli/install.ps1 | iex""#,
            ),
            AgentId::OpenClaw => (
                "curl -fsSL https://openclaw.ai/install.sh | bash -s -- --no-prompt --no-onboard",
                r#"powershell -NoProfile -Command "& ([scriptblock]::Create((irm https://openclaw.ai/install.ps1))) -NoOnboard""#,
            ),
            AgentId::QwenCode => (
                "curl -fsSL https://qwen-code-assets.oss-cn-hangzhou.aliyuncs.com/installation/install-qwen-standalone.sh | bash",
                r#"powershell -NoProfile -ExecutionPolicy ByPass -Command "irm https://qwen-code-assets.oss-cn-hangzhou.aliyuncs.com/installation/install-qwen-standalone.ps1 | iex""#,
            ),
            // Its maker's own script installs version 2, which gwt has not been
            // made for yet, so version 1 stays with npm.
            AgentId::OpenCode => return Some("npm install -g opencode-ai@latest".into()),
            _ => return self.distribution.install_shell_command_on(windows),
        };
        Some(if windows { on_windows } else { unix }.to_owned())
    }
}

const BUILTIN_AGENT_DESCRIPTORS: &[BuiltinAgentDescriptor] = &[
    BuiltinAgentDescriptor {
        id: AgentId::ClaudeCode,
        command: "claude",
        display_name: "Claude Code",
        distribution: DistributionRoute::Npm {
            package: "@anthropic-ai/claude-code",
        },
        setup_args: &[],
        color: AgentColor::Yellow,
        aliases: &["claude", "claudecode", "claude-code", "claude code"],
        cache_key: "claude-code",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::Codex,
        command: "codex",
        display_name: "Codex",
        distribution: DistributionRoute::Npm {
            package: "@openai/codex",
        },
        setup_args: &[],
        color: AgentColor::Cyan,
        aliases: &["codex"],
        cache_key: "codex",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::GrokBuild,
        command: "grok",
        display_name: "Grok Build",
        distribution: DistributionRoute::Npm {
            package: "@xai-official/grok",
        },
        setup_args: &[],
        color: AgentColor::Gray,
        aliases: &["grok", "grok build", "grok-build"],
        cache_key: "grok-build",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::Antigravity,
        command: "agy",
        display_name: "Antigravity CLI",
        // SPEC-3864 FR-010: Antigravity ships only through Google's installer
        // (README "Install"). The npm packages carrying the Antigravity name
        // are name squats with no real binary — never wire an
        // `DistributionRoute::Npm` here, even if one of them looks populated.
        distribution: DistributionRoute::Installer {
            shell_command: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            windows_command: r#"powershell -NoProfile -Command "irm https://antigravity.google/cli/install.ps1 | iex""#,
        },
        setup_args: &[],
        color: AgentColor::Green,
        aliases: &["agy", "antigravity", "antigravity cli", "antigravity-cli"],
        cache_key: "antigravity",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::Copilot,
        command: "gh",
        display_name: "GitHub Copilot",
        // SPEC-3864 FR-012: `gh copilot` runs the `copilot` found on PATH. The
        // extension it once was is retired. This is not `Npm`: the package's
        // command is `copilot`, so a package runner could not start `gh`.
        distribution: DistributionRoute::Installer {
            shell_command: "npm install -g @github/copilot@latest",
            windows_command: "npm install -g @github/copilot@latest",
        },
        setup_args: &[],
        color: AgentColor::Blue,
        aliases: &["gh", "copilot", "github copilot", "github-copilot"],
        cache_key: "copilot",
        version_flag: "--version",
        version_prefix_args: &["copilot"],
    },
    BuiltinAgentDescriptor {
        id: AgentId::MuseCode,
        command: "muse",
        display_name: "Muse Code",
        // Issue #9054: Meta ships a native binary through its own installer.
        // `@muse-code/sdk` on npm is a client library, not the CLI.
        distribution: DistributionRoute::Installer {
            shell_command: "curl -fsSL https://dev.meta.ai/install.sh | bash",
            windows_command: r#"powershell -NoProfile -Command "irm https://dev.meta.ai/install.ps1 | iex""#,
        },
        setup_args: &[],
        color: AgentColor::Blue,
        aliases: &["muse", "musecode", "muse code", "muse-code"],
        cache_key: "muse-code",
        version_flag: "--version",
        version_prefix_args: &[],
    },
];

/// Tools gwt worked with before. Saved work and settings still name them, so
/// gwt knows their names, but it neither offers nor starts them.
const RETIRED_AGENT_DESCRIPTORS: &[BuiltinAgentDescriptor] = &[
    BuiltinAgentDescriptor {
        id: AgentId::OpenCode,
        command: "opencode",
        display_name: "OpenCode",
        // SPEC-3151: OpenCode ships on npm as `opencode-ai` (bin `opencode`),
        // so versioned launches route through the bunx/npx package runner like
        // Codex/Claude Code instead of requiring a native binary in PATH.
        distribution: DistributionRoute::Npm {
            package: "opencode-ai",
        },
        setup_args: &["auth", "login"],
        color: AgentColor::Green,
        aliases: &["opencode", "open-code"],
        cache_key: "opencode",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::OpenClaw,
        command: "openclaw",
        display_name: "OpenClaw",
        // SPEC-3864 FR-009: `openclaw` is the vendor's own npm package (also
        // shipped via Homebrew); npm is the route that enables runtime latest.
        distribution: DistributionRoute::Npm {
            package: "openclaw",
        },
        setup_args: &[],
        color: AgentColor::Blue,
        aliases: &["openclaw", "open-claw"],
        cache_key: "openclaw",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::Hermes,
        command: "hermes",
        display_name: "Hermes Agent",
        // SPEC-3864 FR-011: the npm bridges for Hermes are third-party and
        // unofficial, so only the vendor installer is a default route.
        distribution: DistributionRoute::Installer {
            shell_command:
                "curl -fsSL https://hermesagent.com/install.sh | bash -s -- --non-interactive",
            windows_command: r#"powershell -NoProfile -Command "iex (irm https://hermesagent.com/install.ps1)""#,
        },
        setup_args: &["setup"],
        color: AgentColor::Magenta,
        aliases: &["hermes", "hermes agent", "hermes-agent"],
        cache_key: "hermes",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::QwenCode,
        command: "qwen",
        display_name: "Qwen Code",
        distribution: DistributionRoute::Npm {
            package: "@qwen-code/qwen-code",
        },
        setup_args: &[],
        color: AgentColor::Magenta,
        aliases: &["qwen", "qwencode", "qwen code", "qwen-code"],
        cache_key: "qwen-code",
        version_flag: "--version",
        version_prefix_args: &[],
    },
    BuiltinAgentDescriptor {
        id: AgentId::ZCode,
        command: "zcode",
        display_name: "ZCode",
        // Issue #9072: Z.ai publishes the CLI as source only. The npm packages
        // named after it are unofficial, so gwt offers no install command.
        distribution: DistributionRoute::None,
        setup_args: &[],
        color: AgentColor::Cyan,
        aliases: &["zcode", "z-code", "z code"],
        cache_key: "zcode",
        version_flag: "--version",
        version_prefix_args: &[],
    },
];

/// The tools gwt works with.
pub fn builtin_agent_descriptors() -> &'static [BuiltinAgentDescriptor] {
    BUILTIN_AGENT_DESCRIPTORS
}

/// Those, and the ones that saved work may name.
pub fn known_agent_descriptors() -> impl Iterator<Item = &'static BuiltinAgentDescriptor> {
    BUILTIN_AGENT_DESCRIPTORS
        .iter()
        .chain(RETIRED_AGENT_DESCRIPTORS)
}

pub fn builtin_agent_descriptor_for_command(
    command: &str,
) -> Option<&'static BuiltinAgentDescriptor> {
    builtin_agent_descriptors()
        .iter()
        .find(|descriptor| descriptor.command == command)
}

/// Normalize a raw agent identifier string (command name, display name, or
/// persisted `agent_id`) back into an [`AgentId`].
///
/// 既知のエージェントは表記揺れを吸収して確定する (`"claude"`,
/// `"ClaudeCode"`, `"claude-code"` → `ClaudeCode`)。空文字または
/// 空白のみの入力は `None`。それ以外の未知文字列は `Custom(trimmed)`。
///
/// SPEC #2133 FR-012 / gwt-core::BoardEntry::origin_agent_id の
/// 正規化で使用される。
pub fn resolve_agent_id(raw: &str) -> Option<AgentId> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(descriptor) = known_agent_descriptors().find(|descriptor| {
        descriptor.aliases.iter().any(|alias| *alias == lower)
            || descriptor.command == lower
            || descriptor.display_name.eq_ignore_ascii_case(trimmed)
    }) {
        Some(descriptor.id.clone())
    } else {
        Some(AgentId::Custom(trimmed.to_string()))
    }
}

/// Static information about an agent, combining identity with presentation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInfo {
    pub id: AgentId,
    pub display_name: String,
    pub command: String,
    pub package_name: Option<String>,
    pub color: AgentColor,
}

impl AgentInfo {
    /// Build an `AgentInfo` from an `AgentId` using defaults.
    pub fn from_id(id: AgentId) -> Self {
        Self {
            display_name: id.display_name().to_string(),
            command: id.command().to_string(),
            package_name: id.npm_package().map(std::string::ToString::to_string),
            color: id.default_color(),
            id,
        }
    }
}

/// UI color for agent display.
///
/// Wire 表現は snake_case 小文字固定 (`"yellow"` / `"cyan"` など)。
/// フロント側の CSS 変数名 (`--agent-*`) と 1 対 1 対応させ、色値の
/// ハードコードを `crates/gwt/web/index.html` に持ち込まないための
/// 制約。See SPEC #2133 FR-001 / FR-002.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentColor {
    Green,
    Blue,
    Cyan,
    Yellow,
    Magenta,
    Gray,
}

/// Runtime status of an agent process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentStatus {
    #[default]
    Unknown,
    #[serde(alias = "running", alias = "Running")]
    Running,
    #[serde(alias = "idle", alias = "Idle")]
    Idle,
    #[serde(
        rename = "Waiting",
        alias = "waiting",
        alias = "Waiting",
        alias = "waiting_input",
        alias = "WaitingInput"
    )]
    WaitingInput,
    #[serde(alias = "stopped", alias = "Stopped")]
    Stopped,
    #[serde(alias = "interrupted", alias = "Interrupted")]
    Interrupted,
}

/// Session start mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionMode {
    #[default]
    Normal,
    Continue,
    Resume,
}

/// Who started a session (Issue #4217 FR-002).
///
/// The launcher is the only party that knows this for certain, so it is
/// stamped onto the durable Session record at launch instead of being
/// inferred later from ambient environment variables. `GWT_AUTONOMOUS_EXECUTION`
/// is set only when the project opted into unattended autonomous mode, so an
/// Issues launch made while that preference reads false used to
/// classify itself as human-driven and then stall waiting for a human who was
/// never there (#3777, #3697).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchRoute {
    /// A human started this launch from the GUI (Start Work / Continue work).
    /// Legacy Session records without the field deserialize as this, which
    /// keeps every pre-#4217 session on the human-gated behavior.
    #[default]
    Manual,
    /// Issues claimed the owner Issue and launched this session
    /// with nobody watching.
    Autonomous,
}

impl LaunchRoute {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Autonomous => "autonomous",
        }
    }

    /// Whether a human is expected to be watching this session.
    ///
    /// The single question every visual-verification gate actually asks.
    #[must_use]
    pub fn is_attended(self) -> bool {
        matches!(self, Self::Manual)
    }
}

/// Runtime target for launching an agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchRuntimeTarget {
    #[default]
    Host,
    Docker,
}

/// Windows Host shell used to wrap interactive launch commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowsShellKind {
    CommandPrompt,
    WindowsPowerShell,
    #[serde(rename = "power_shell_7", alias = "power_shell7")]
    PowerShell7,
}

/// Non-persisted lifecycle intent for a Docker launch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DockerLifecycleIntent {
    #[default]
    Connect,
    Start,
    Restart,
    Recreate,
    CreateAndStart,
}

impl DockerLifecycleIntent {
    /// What a Session keeps of the choice made for one launch (SPEC docker-
    /// devcontainer-ui FR-018).
    ///
    /// `Restart` and `Recreate` were asked for once. Repeating them when the
    /// conversation continues would stop every other agent working in the same
    /// container, so they are kept as `Connect`, which still starts a stopped
    /// service.
    pub fn without_one_time_action(self) -> Self {
        match self {
            Self::Restart | Self::Recreate => Self::Connect,
            Self::Connect | Self::Start | Self::CreateAndStart => self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_id_command_returns_expected() {
        assert_eq!(AgentId::ClaudeCode.command(), "claude");
        assert_eq!(AgentId::Codex.command(), "codex");
        assert_eq!(AgentId::GrokBuild.command(), "grok");
        assert_eq!(AgentId::Antigravity.command(), "agy");
        assert_eq!(AgentId::OpenCode.command(), "opencode");
        assert_eq!(AgentId::OpenClaw.command(), "openclaw");
        assert_eq!(AgentId::Hermes.command(), "hermes");
        assert_eq!(AgentId::Copilot.command(), "gh");
        assert_eq!(AgentId::Custom("aider".into()).command(), "aider");
    }

    #[test]
    fn agent_id_display_name_returns_expected() {
        assert_eq!(AgentId::ClaudeCode.display_name(), "Claude Code");
        assert_eq!(AgentId::GrokBuild.display_name(), "Grok Build");
        assert_eq!(AgentId::Antigravity.display_name(), "Antigravity CLI");
        assert_eq!(AgentId::OpenCode.display_name(), "OpenCode");
        assert_eq!(AgentId::OpenClaw.display_name(), "OpenClaw");
        assert_eq!(AgentId::Hermes.display_name(), "Hermes Agent");
        assert_eq!(AgentId::Copilot.display_name(), "GitHub Copilot");
        assert_eq!(AgentId::Custom("aider".into()).display_name(), "aider");
    }

    #[test]
    fn agent_id_npm_package() {
        assert_eq!(
            AgentId::ClaudeCode.npm_package(),
            Some("@anthropic-ai/claude-code")
        );
        assert_eq!(AgentId::Antigravity.npm_package(), None);
        assert_eq!(AgentId::GrokBuild.npm_package(), Some("@xai-official/grok"));
        assert_eq!(AgentId::OpenCode.npm_package(), Some("opencode-ai"));
        assert_eq!(AgentId::OpenClaw.npm_package(), Some("openclaw"));
        assert_eq!(AgentId::Hermes.npm_package(), None);
        assert_eq!(AgentId::Custom("x".into()).npm_package(), None);
    }

    #[test]
    fn agent_id_default_color() {
        assert_eq!(AgentId::ClaudeCode.default_color(), AgentColor::Yellow);
        assert_eq!(AgentId::Codex.default_color(), AgentColor::Cyan);
        assert_eq!(AgentId::GrokBuild.default_color(), AgentColor::Gray);
        assert_eq!(AgentId::Antigravity.default_color(), AgentColor::Green);
        assert_eq!(AgentId::OpenCode.default_color(), AgentColor::Green);
        assert_eq!(AgentId::OpenClaw.default_color(), AgentColor::Blue);
        assert_eq!(AgentId::Hermes.default_color(), AgentColor::Magenta);
        assert_eq!(
            AgentId::Custom("x".into()).default_color(),
            AgentColor::Gray
        );
    }

    #[test]
    fn agent_info_from_id() {
        let info = AgentInfo::from_id(AgentId::ClaudeCode);
        assert_eq!(info.display_name, "Claude Code");
        assert_eq!(info.command, "claude");
        assert_eq!(info.color, AgentColor::Yellow);
        assert_eq!(info.package_name, Some("@anthropic-ai/claude-code".into()));
    }

    #[test]
    fn builtin_agent_descriptors_drive_agent_info_contract() {
        let descriptors = builtin_agent_descriptors();
        assert_eq!(descriptors.len(), 6);

        for descriptor in descriptors {
            let info = AgentInfo::from_id(descriptor.id.clone());
            assert_eq!(info.command, descriptor.command, "{:?}", descriptor.id);
            assert_eq!(
                info.display_name, descriptor.display_name,
                "{:?}",
                descriptor.id
            );
            assert_eq!(
                info.package_name.as_deref(),
                descriptor.distribution.npm_package()
            );
            assert_eq!(info.color, descriptor.color);
            assert_eq!(
                resolve_agent_id(descriptor.command),
                Some(descriptor.id.clone()),
                "{} must resolve through the same descriptor registry",
                descriptor.command
            );
        }
    }

    #[test]
    fn grok_build_descriptor_matches_official_cli_contract() {
        let descriptor =
            builtin_agent_descriptor_for_command("grok").expect("Grok Build must be built in");

        assert_eq!(descriptor.id, AgentId::GrokBuild);
        assert_eq!(descriptor.display_name, "Grok Build");
        assert_eq!(
            descriptor.distribution.npm_package(),
            Some("@xai-official/grok")
        );
        assert_eq!(descriptor.cache_key, "grok-build");
        assert_eq!(descriptor.version_flag, "--version");
        assert!(descriptor.version_prefix_args.is_empty());
        assert!(descriptor.aliases.contains(&"grok build"));
        assert!(descriptor.aliases.contains(&"grok-build"));
    }

    #[test]
    fn antigravity_descriptor_uses_native_agy_without_npm_package() {
        let descriptor =
            builtin_agent_descriptor_for_command("agy").expect("Antigravity must be built in");

        assert_eq!(descriptor.command, "agy");
        assert_eq!(descriptor.display_name, "Antigravity CLI");
        assert_eq!(descriptor.distribution.npm_package(), None);
        assert_eq!(descriptor.cache_key, "antigravity");
        assert_eq!(descriptor.version_flag, "--version");
        assert!(descriptor.aliases.contains(&"antigravity"));
        assert!(descriptor.aliases.contains(&"antigravity-cli"));
    }

    /// SPEC-3864 FR-001 (AC-1): the descriptor distinguishes every
    /// distribution route kind, and each kind answers the two questions the
    /// wizard asks: "can gwt run `latest` at launch?" and "what installs it
    /// ahead of time?".
    #[test]
    fn distribution_route_kinds_are_distinguishable() {
        let cases: [(DistributionRoute, Option<&str>, bool, Option<&str>); 5] = [
            (
                DistributionRoute::Npm {
                    package: "@example/cli",
                },
                Some("@example/cli"),
                true,
                None,
            ),
            (
                DistributionRoute::Homebrew {
                    formula: "example/tap/cli",
                },
                None,
                false,
                Some("brew install example/tap/cli"),
            ),
            (
                DistributionRoute::GhExtension {
                    repository: "example/gh-cli",
                },
                None,
                false,
                Some("gh extension install example/gh-cli"),
            ),
            (
                DistributionRoute::Installer {
                    shell_command: "curl -fsSL https://example.test/install.sh | bash",
                    windows_command: "install.cmd",
                },
                None,
                false,
                Some("curl -fsSL https://example.test/install.sh | bash"),
            ),
            (DistributionRoute::None, None, false, None),
        ];
        for (route, npm_package, supports_latest, install_command) in cases {
            assert_eq!(route.npm_package(), npm_package, "{route:?}");
            assert_eq!(
                route.supports_runtime_latest(),
                supports_latest,
                "{route:?}"
            );
            assert_eq!(
                route.install_shell_command_on(false).as_deref(),
                install_command,
                "{route:?}"
            );
        }
    }

    /// SPEC-3864 FR-009..FR-012 (AC-8..AC-11): each built-in declares the
    /// route gwt actually uses, table-driven so adding an agent means adding
    /// one row here and one descriptor entry.
    #[test]
    fn builtin_descriptors_declare_expected_distribution_routes() {
        let cases = [
            (
                AgentId::ClaudeCode,
                DistributionRoute::Npm {
                    package: "@anthropic-ai/claude-code",
                },
            ),
            (
                AgentId::Codex,
                DistributionRoute::Npm {
                    package: "@openai/codex",
                },
            ),
            (
                AgentId::GrokBuild,
                DistributionRoute::Npm {
                    package: "@xai-official/grok",
                },
            ),
            (
                AgentId::Antigravity,
                DistributionRoute::Installer {
                    shell_command: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
                    windows_command: r#"powershell -NoProfile -Command "irm https://antigravity.google/cli/install.ps1 | iex""#,
                },
            ),
            (
                AgentId::OpenCode,
                DistributionRoute::Npm {
                    package: "opencode-ai",
                },
            ),
            (
                AgentId::OpenClaw,
                DistributionRoute::Npm {
                    package: "openclaw",
                },
            ),
            (
                AgentId::Hermes,
                DistributionRoute::Installer {
                    shell_command: "curl -fsSL https://hermesagent.com/install.sh | bash -s -- --non-interactive",
                    windows_command: r#"powershell -NoProfile -Command "iex (irm https://hermesagent.com/install.ps1)""#,
                },
            ),
            (
                AgentId::Copilot,
                DistributionRoute::Installer {
                    shell_command: "npm install -g @github/copilot@latest",
                    windows_command: "npm install -g @github/copilot@latest",
                },
            ),
            (
                AgentId::MuseCode,
                DistributionRoute::Installer {
                    shell_command: "curl -fsSL https://dev.meta.ai/install.sh | bash",
                    windows_command: r#"powershell -NoProfile -Command "irm https://dev.meta.ai/install.ps1 | iex""#,
                },
            ),
            (
                AgentId::QwenCode,
                DistributionRoute::Npm {
                    package: "@qwen-code/qwen-code",
                },
            ),
            (AgentId::ZCode, DistributionRoute::None),
        ];
        assert_eq!(cases.len(), known_agent_descriptors().count());
        for (id, expected) in cases {
            let descriptor = id.builtin_descriptor().expect("built-in descriptor");
            assert_eq!(descriptor.distribution, expected, "{id:?}");
            assert_eq!(id.distribution(), expected, "{id:?}");
            assert_eq!(id.npm_package(), expected.npm_package(), "{id:?}");
        }
        assert_eq!(
            AgentId::Custom("x".into()).distribution(),
            DistributionRoute::None
        );
        assert_eq!(AgentId::Custom("x".into()).npm_package(), None);
    }

    #[test]
    fn a_tool_gwt_worked_with_before_is_known_but_not_offered() {
        for name in [
            "Hermes Agent",
            "openclaw",
            "open-code",
            "Qwen Code",
            "ZCode",
        ] {
            let agent = resolve_agent_id(name).unwrap();
            assert!(!matches!(agent, AgentId::Custom(_)), "{name}");
            assert!(builtin_agent_descriptor_for_command(agent.command()).is_none());
            let notice = agent.retired_notice().unwrap();
            assert!(notice.contains(agent.display_name()), "{notice}");
        }
        for tool in builtin_agent_descriptors() {
            assert_eq!(tool.id.retired_notice(), None);
        }
    }

    /// SPEC-3864 FR-010 (AC-9): Antigravity never routes through npm. The
    /// same-named npm packages are name squats, and the ban is written next
    /// to the descriptor so nobody "fixes" the missing package later.
    #[test]
    fn antigravity_rejects_npm_route_and_documents_squat_ban() {
        let descriptor =
            builtin_agent_descriptor_for_command("agy").expect("Antigravity must be built in");
        assert_eq!(descriptor.distribution.npm_package(), None);
        assert!(!descriptor.distribution.supports_runtime_latest());
        let source = include_str!("types.rs");
        let table_start = source
            .find("const BUILTIN_AGENT_DESCRIPTORS")
            .expect("descriptor table");
        let antigravity_entry = source[table_start..]
            .find("id: AgentId::Antigravity")
            .expect("Antigravity entry");
        let entry_start = table_start + antigravity_entry;
        let window = &source[entry_start..(entry_start + 1200).min(source.len())];
        assert!(
            window.contains("squat"),
            "the Antigravity descriptor must carry the npm squat ban"
        );
    }

    /// SPEC-3864 FR-011 (AC-10): Hermes does not default to a third-party
    /// npm bridge; only the vendor installer is a distribution route.
    #[test]
    fn hermes_default_route_excludes_third_party_npm() {
        assert_eq!(AgentId::Hermes.npm_package(), None);
        assert!(matches!(
            AgentId::Hermes.distribution(),
            DistributionRoute::Installer { .. }
        ));
    }

    #[test]
    fn agent_status_default_is_unknown() {
        assert_eq!(AgentStatus::default(), AgentStatus::Unknown);
    }

    #[test]
    fn agent_status_waiting_preserves_wire_contract_and_legacy_aliases() {
        let json = serde_json::to_string(&AgentStatus::WaitingInput).unwrap();
        assert_eq!(json, "\"Waiting\"");

        for raw in [
            "\"Waiting\"",
            "\"waiting\"",
            "\"waiting_input\"",
            "\"WaitingInput\"",
        ] {
            let parsed: AgentStatus = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, AgentStatus::WaitingInput, "{raw}");
        }
    }

    #[test]
    fn agent_status_idle_preserves_wire_contract_and_aliases() {
        let json = serde_json::to_string(&AgentStatus::Idle).unwrap();
        assert_eq!(json, "\"Idle\"");

        for raw in ["\"Idle\"", "\"idle\""] {
            let parsed: AgentStatus = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, AgentStatus::Idle, "{raw}");
        }
    }

    #[test]
    fn session_mode_default_is_normal() {
        assert_eq!(SessionMode::default(), SessionMode::Normal);
    }

    #[test]
    fn supports_resume_picker_only_for_picker_capable_builtins() {
        // SPEC-2014 2026-05-18 amendment FR-C: Claude Code・Codex・Muse Code・Qwen Code のみ
        // interactive picker (`claude --resume` / `codex resume` / `muse resume` /
        // `qwen --resume`) を持つ。
        assert!(AgentId::ClaudeCode.supports_resume_picker());
        assert!(AgentId::Codex.supports_resume_picker());
        assert!(AgentId::MuseCode.supports_resume_picker());
        assert!(AgentId::QwenCode.supports_resume_picker());
        for non_picker in [
            AgentId::ZCode,
            AgentId::Antigravity,
            AgentId::GrokBuild,
            AgentId::OpenCode,
            AgentId::OpenClaw,
            AgentId::Hermes,
            AgentId::Copilot,
            AgentId::Custom("aider".into()),
        ] {
            assert!(
                !non_picker.supports_resume_picker(),
                "{non_picker:?} should not advertise picker support"
            );
        }
    }

    #[test]
    fn supports_continue_latest_only_for_agents_with_latest_session_args() {
        for supported in [
            AgentId::ClaudeCode,
            AgentId::Codex,
            AgentId::GrokBuild,
            resolve_agent_id("agy").expect("Antigravity must resolve"),
            AgentId::OpenCode,
            AgentId::Hermes,
            AgentId::QwenCode,
            AgentId::ZCode,
        ] {
            assert!(
                supported.supports_continue_latest(),
                "{supported:?} should support latest-session continue"
            );
        }
        for unsupported in [
            AgentId::OpenClaw,
            AgentId::Copilot,
            AgentId::MuseCode,
            AgentId::Custom("aider".into()),
        ] {
            assert!(
                !unsupported.supports_continue_latest(),
                "{unsupported:?} should not advertise latest-session continue"
            );
        }
    }

    #[test]
    fn supports_resume_session_id_matches_agents_with_specific_resume_args() {
        for supported in [
            AgentId::ClaudeCode,
            AgentId::Codex,
            AgentId::GrokBuild,
            resolve_agent_id("agy").expect("Antigravity must resolve"),
            AgentId::OpenCode,
            AgentId::OpenClaw,
            AgentId::Hermes,
            AgentId::MuseCode,
            AgentId::QwenCode,
            AgentId::ZCode,
        ] {
            assert!(
                supported.supports_resume_session_id(),
                "{supported:?} should support explicit session resume"
            );
        }
        for unsupported in [AgentId::Copilot, AgentId::Custom("aider".into())] {
            assert!(
                !unsupported.supports_resume_session_id(),
                "{unsupported:?} should not advertise explicit session resume"
            );
        }
    }

    #[test]
    fn supports_fast_mode_only_for_fast_capable_builtins() {
        assert!(AgentId::ClaudeCode.supports_fast_mode());
        assert!(AgentId::Codex.supports_fast_mode());
        for unsupported in [
            AgentId::Antigravity,
            AgentId::GrokBuild,
            AgentId::OpenCode,
            AgentId::OpenClaw,
            AgentId::Hermes,
            AgentId::Copilot,
            AgentId::MuseCode,
            AgentId::QwenCode,
            AgentId::ZCode,
            AgentId::Custom("aider".into()),
        ] {
            assert!(
                !unsupported.supports_fast_mode(),
                "{unsupported:?} should not advertise Fast mode support"
            );
        }
    }

    #[test]
    fn grok_build_advertises_freetext_model() {
        // SPEC-1921 T483: Grok Build accepts an arbitrary launch model name;
        // an empty value delegates model selection to the CLI/config.
        assert!(AgentId::GrokBuild.supports_freetext_model());
    }

    /// Issue #9054: what the vendor does not document stays unsupported, and an
    /// agent without gwt's hooks tells the operator so.
    #[test]
    fn muse_code_claims_only_documented_capabilities() {
        assert!(AgentId::MuseCode.supports_freetext_model());
        assert!(!AgentId::MuseCode.supports_monitor_initial_prompt());
        assert!(!AgentId::MuseCode.supports_provider_selection());
        assert!(!AgentId::MuseCode.supports_profile_selection());
        let notice = AgentId::MuseCode.safety_hooks_notice().expect("notice");
        assert!(notice.contains("safety hooks do not run"), "{notice}");
        for hooked in [AgentId::ClaudeCode, AgentId::Codex, AgentId::GrokBuild] {
            assert_eq!(hooked.safety_hooks_notice(), None, "{hooked:?}");
        }
    }

    /// Issue #9072: Qwen Code and ZCode stay out of Issue work until the real
    /// CLIs are measured, and each says that gwt's hooks do not run there.
    #[test]
    fn qwen_code_and_zcode_claim_only_documented_capabilities() {
        assert!(AgentId::QwenCode.supports_freetext_model());
        // ZCode has no `--model`; its own settings file decides.
        assert!(!AgentId::ZCode.supports_freetext_model());
        assert!(AgentId::QwenCode.accepts_initial_prompt());
        assert!(!AgentId::ZCode.accepts_initial_prompt());
        for agent in [AgentId::QwenCode, AgentId::ZCode] {
            assert!(!agent.supports_monitor_initial_prompt(), "{agent:?}");
            assert!(!agent.supports_provider_selection(), "{agent:?}");
            let notice = agent.safety_hooks_notice().expect("notice");
            assert!(
                notice.contains(&format!("hooks do not run in {agent}")),
                "{notice}"
            );
        }
        let qwen = AgentId::QwenCode.safety_hooks_notice().expect("notice");
        assert!(qwen.contains("Coding Plan also forbids"), "{qwen}");
    }

    #[test]
    fn hermes_advertises_provider_profile_and_freetext_model() {
        assert!(AgentId::Hermes.supports_provider_selection());
        assert!(AgentId::Hermes.supports_profile_selection());
        assert!(AgentId::Hermes.supports_freetext_model());
        // SPEC-3151 FR-008: OpenCode also takes a free-text `provider/model`
        // string, but it does not expose Hermes-style provider/profile flags.
        assert!(AgentId::OpenCode.supports_freetext_model());
        assert!(!AgentId::OpenCode.supports_provider_selection());
        assert!(!AgentId::OpenCode.supports_profile_selection());
        for other in [AgentId::ClaudeCode, AgentId::Codex] {
            assert!(!other.supports_provider_selection());
            assert!(!other.supports_profile_selection());
            assert!(!other.supports_freetext_model());
        }
    }

    #[test]
    fn agent_id_display_trait() {
        assert_eq!(format!("{}", AgentId::ClaudeCode), "Claude Code");
        assert_eq!(format!("{}", AgentId::Custom("aider".into())), "aider");
    }

    #[test]
    fn resolve_agent_id_maps_known_identifiers() {
        let claude_inputs = ["claude", "ClaudeCode", "Claude Code", "claude-code"];
        for raw in claude_inputs {
            assert_eq!(resolve_agent_id(raw), Some(AgentId::ClaudeCode), "{raw}");
        }
        assert_eq!(resolve_agent_id("codex"), Some(AgentId::Codex));
        assert_eq!(resolve_agent_id("Codex"), Some(AgentId::Codex));
        for raw in ["grok", "Grok Build", "grok-build"] {
            assert_eq!(resolve_agent_id(raw), Some(AgentId::GrokBuild), "{raw}");
        }
        for raw in ["gemini", "Gemini CLI (legacy)", "gemini-cli"] {
            assert_eq!(
                resolve_agent_id(raw),
                Some(AgentId::Custom(raw.into())),
                "{raw}"
            );
        }
        assert_eq!(
            resolve_agent_id("agy").map(|id| id.command().to_string()),
            Some("agy".into())
        );
        assert_eq!(
            resolve_agent_id("Antigravity CLI").map(|id| id.display_name().to_string()),
            Some("Antigravity CLI".into())
        );
        assert_eq!(resolve_agent_id("opencode"), Some(AgentId::OpenCode));
        assert_eq!(resolve_agent_id("OpenCode"), Some(AgentId::OpenCode));
        assert_eq!(resolve_agent_id("open-code"), Some(AgentId::OpenCode));
        assert_eq!(resolve_agent_id("openclaw"), Some(AgentId::OpenClaw));
        assert_eq!(resolve_agent_id("OpenClaw"), Some(AgentId::OpenClaw));
        assert_eq!(resolve_agent_id("open-claw"), Some(AgentId::OpenClaw));
        assert_eq!(resolve_agent_id("hermes"), Some(AgentId::Hermes));
        assert_eq!(resolve_agent_id("Hermes Agent"), Some(AgentId::Hermes));
        assert_eq!(resolve_agent_id("hermes-agent"), Some(AgentId::Hermes));
        assert_eq!(resolve_agent_id("gh"), Some(AgentId::Copilot));
        assert_eq!(resolve_agent_id("copilot"), Some(AgentId::Copilot));
        assert_eq!(resolve_agent_id("GitHub Copilot"), Some(AgentId::Copilot));
        for raw in ["muse", "Muse Code", "muse-code", "MuseCode"] {
            assert_eq!(resolve_agent_id(raw), Some(AgentId::MuseCode), "{raw}");
        }
        for raw in ["qwen", "Qwen Code", "qwen-code", "QwenCode"] {
            assert_eq!(resolve_agent_id(raw), Some(AgentId::QwenCode), "{raw}");
        }
        for raw in ["zcode", "ZCode", "z-code"] {
            assert_eq!(resolve_agent_id(raw), Some(AgentId::ZCode), "{raw}");
        }
    }

    #[test]
    fn resolve_agent_id_returns_none_for_empty() {
        assert_eq!(resolve_agent_id(""), None);
        assert_eq!(resolve_agent_id("   "), None);
        assert_eq!(resolve_agent_id("\t\n"), None);
    }

    #[test]
    fn resolve_agent_id_falls_back_to_custom() {
        assert_eq!(
            resolve_agent_id("my-aider"),
            Some(AgentId::Custom("my-aider".into()))
        );
        assert_eq!(
            resolve_agent_id("  aider  "),
            Some(AgentId::Custom("aider".into())),
            "trims whitespace"
        );
        assert_eq!(
            resolve_agent_id("unknown-cli"),
            Some(AgentId::Custom("unknown-cli".into()))
        );
    }

    #[test]
    fn resolve_agent_id_does_not_infer_known_agents_from_custom_names() {
        let custom_inputs = [
            "my-claude-wrapper",
            "codex-wrapper",
            "grok-helper",
            "gemini-helper",
            "antigravity-helper",
            "opencode-mentor",
            "openclaw-mentor",
            "hermes-helper",
            "copilot-mentor",
            "github-copilot-wrapper",
        ];
        for raw in custom_inputs {
            assert_eq!(
                resolve_agent_id(raw),
                Some(AgentId::Custom(raw.into())),
                "{raw}"
            );
        }
    }

    #[test]
    fn resolve_agent_id_feeds_default_color() {
        // FR-012 → resolve_agent_id → default_color 連携の確認
        let cases = [
            ("claude", AgentColor::Yellow),
            ("codex", AgentColor::Cyan),
            ("grok", AgentColor::Gray),
            ("agy", AgentColor::Green),
            ("antigravity", AgentColor::Green),
            ("gemini", AgentColor::Gray),
            ("opencode", AgentColor::Green),
            ("openclaw", AgentColor::Blue),
            ("hermes", AgentColor::Magenta),
            ("gh", AgentColor::Blue),
            ("muse", AgentColor::Blue),
            ("qwen", AgentColor::Magenta),
            ("zcode", AgentColor::Cyan),
            ("my-custom", AgentColor::Gray),
        ];
        for (raw, expected) in cases {
            let color = resolve_agent_id(raw)
                .map(|id| id.default_color())
                .expect("non-empty input");
            assert_eq!(color, expected, "{raw}");
        }
    }

    #[test]
    fn agent_id_serde_roundtrip() {
        let ids = vec![
            AgentId::ClaudeCode,
            AgentId::Codex,
            AgentId::GrokBuild,
            AgentId::Antigravity,
            AgentId::OpenCode,
            AgentId::OpenClaw,
            AgentId::Hermes,
            AgentId::Copilot,
            AgentId::MuseCode,
            AgentId::QwenCode,
            AgentId::ZCode,
            AgentId::Custom("test".into()),
        ];
        for id in ids {
            let json = serde_json::to_string(&id).unwrap();
            let parsed: AgentId = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, id);
        }
    }

    #[test]
    fn agent_color_serde_roundtrip() {
        let color = AgentColor::Cyan;
        let json = serde_json::to_string(&color).unwrap();
        let parsed: AgentColor = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, color);
    }

    #[test]
    fn agent_color_serializes_as_snake_case() {
        // CSS variable names (--agent-claude など) と 1 対 1 対応させるため、
        // wire 表現は snake_case 小文字固定。
        let pairs = [
            (AgentColor::Yellow, "\"yellow\""),
            (AgentColor::Cyan, "\"cyan\""),
            (AgentColor::Magenta, "\"magenta\""),
            (AgentColor::Green, "\"green\""),
            (AgentColor::Blue, "\"blue\""),
            (AgentColor::Gray, "\"gray\""),
        ];
        for (color, expected) in pairs {
            let json = serde_json::to_string(&color).unwrap();
            assert_eq!(json, expected, "serialize form for {color:?}");
            let parsed: AgentColor = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, color);
        }
    }

    #[test]
    fn windows_shell_kind_wire_values_are_stable() {
        assert_eq!(
            serde_json::to_string(&WindowsShellKind::CommandPrompt).unwrap(),
            "\"command_prompt\""
        );
        assert_eq!(
            serde_json::from_str::<WindowsShellKind>("\"windows_power_shell\"").unwrap(),
            WindowsShellKind::WindowsPowerShell
        );
        assert_eq!(
            serde_json::from_str::<WindowsShellKind>("\"power_shell_7\"").unwrap(),
            WindowsShellKind::PowerShell7
        );
        assert_eq!(
            serde_json::from_str::<WindowsShellKind>("\"power_shell7\"").unwrap(),
            WindowsShellKind::PowerShell7
        );
    }
}
