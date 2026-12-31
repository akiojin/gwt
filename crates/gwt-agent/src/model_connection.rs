//! How one launch is pointed at another service or a model server
//! (the runtime-environment-model specification, FR-037).
//!
//! Only this launch changes: the user's own settings of the tool are not
//! touched. The key goes to the process as an environment variable, apart from
//! the launch configuration, so it is neither an argument nor on record.

use crate::{
    launch::{codex_runner_prefix_len, command_basename},
    AgentId, LaunchConfig, LaunchRuntimeTarget,
};

/// The variable Codex, and the helper of Claude Code, read the key from.
pub const MODEL_KEY_ENV: &str = "GWT_MODEL_API_KEY";
/// Codex keeps the names of its built-in providers for itself.
const CODEX_PROVIDER: &str = "gwt-connection";
/// The address of Claude Code's own maker.
const ANTHROPIC: &str = "https://api.anthropic.com";
/// What a tool that insists on a key sends to a server that needs none.
/// Without it Claude Code could send the user's own sign-in there.
const NO_KEY: &str = "none";
/// A model on this computer can take minutes to answer.
const ANSWER_TIMEOUT_MS: &str = "3000000";

/// A form of API a server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiForm {
    /// `/v1/messages`
    Messages,
    /// `/v1/responses`
    Responses,
    /// `/v1/chat/completions`
    ChatCompletions,
}

/// A company whose models Claude Code and Codex can use with a key of its
/// own. The person never types these addresses. A company is here only when
/// its own guide names the tools and the addresses (FR-037).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherCompany {
    ZAi,
    DeepSeek,
    Moonshot,
}

impl OtherCompany {
    pub const ALL: [Self; 3] = [Self::ZAi, Self::DeepSeek, Self::Moonshot];

    /// The name in gwt's files and messages. It never changes.
    pub fn id(self) -> &'static str {
        match self {
            Self::ZAi => "zai",
            Self::DeepSeek => "deepseek",
            Self::Moonshot => "moonshot",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|company| company.id() == id)
    }

    /// What its keys count as where work goes to one tool or the next: a tool
    /// of their own, although Claude Code or Codex runs on them.
    pub fn tool(self) -> &'static str {
        match self {
            Self::ZAi => "company-zai",
            Self::DeepSeek => "company-deepseek",
            Self::Moonshot => "company-moonshot",
        }
    }

    pub fn from_tool(tool: &str) -> Option<Self> {
        let tool = tool.trim();
        Self::ALL
            .into_iter()
            .find(|company| company.tool().eq_ignore_ascii_case(tool))
    }

    /// Its models with whose they are: `Z.ai GLM`, `DeepSeek`.
    pub fn full_name(self) -> String {
        let (name, product) = (self.name(), self.product());
        if product.starts_with(name) {
            product.to_owned()
        } else {
            format!("{name} {product}")
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ZAi => "Z.ai",
            Self::DeepSeek => "DeepSeek",
            Self::Moonshot => "Moonshot AI",
        }
    }

    /// What its models are called.
    pub fn product(self) -> &'static str {
        match self {
            Self::ZAi => "GLM",
            Self::DeepSeek => "DeepSeek",
            Self::Moonshot => "Kimi",
        }
    }

    /// Where it lists the models a key can use, without writing any text.
    pub fn models_url(self) -> &'static str {
        match self {
            Self::ZAi => "https://api.z.ai/api/anthropic/v1/models",
            Self::DeepSeek => "https://api.deepseek.com/models",
            Self::Moonshot => "https://api.moonshot.ai/v1/models",
        }
    }

    /// Its address for one form, as its guide writes it for the tool.
    fn url(self, form: ApiForm) -> &'static str {
        match (self, form) {
            (Self::ZAi, ApiForm::Messages) => "https://api.z.ai/api/anthropic",
            (Self::ZAi, _) => "https://api.z.ai/api/v1",
            (Self::DeepSeek, ApiForm::Messages) => "https://api.deepseek.com/anthropic",
            (Self::DeepSeek, _) => "https://api.deepseek.com",
            (Self::Moonshot, ApiForm::Messages) => "https://api.moonshot.ai/anthropic",
            (Self::Moonshot, _) => "https://api.moonshot.ai/v1",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelService<'a> {
    /// It has an address of its own for each form.
    Company(OtherCompany),
    /// A server at an address the user gave, with the forms it answered to.
    Server { url: &'a str, forms: &'a [ApiForm] },
}

/// Secrets of one launch, for the environment of the process alone.
#[derive(Clone, PartialEq, Eq)]
pub struct LaunchSecret {
    pub env: &'static str,
    pub value: String,
}

impl std::fmt::Debug for LaunchSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "LaunchSecret({})", self.env)
    }
}

/// The form `tool` would speak to `service`, or why it cannot be used there.
pub fn form_for(tool: &AgentId, service: &ModelService<'_>) -> Result<ApiForm, String> {
    use ApiForm::{ChatCompletions, Messages, Responses};
    let name = tool.display_name();
    let spoken: &[ApiForm] = match tool {
        AgentId::ClaudeCode => &[Messages],
        AgentId::Codex => &[Responses],
        AgentId::QwenCode => &[ChatCompletions, Responses, Messages],
        _ => return Err(format!("{name} cannot be connected to another service.")),
    };
    let offered: &[ApiForm] = match service {
        // Their guides name Claude Code and Codex, not this tool.
        ModelService::Company(_) if *tool == AgentId::QwenCode => &[],
        ModelService::Company(_) => &[Messages, Responses],
        ModelService::Server { forms, .. } => forms,
    };
    spoken
        .iter()
        .copied()
        .find(|form| offered.contains(form))
        .ok_or_else(|| match service {
            ModelService::Company(company) => {
                format!("{name} cannot use an API key of {}.", company.name())
            }
            ModelService::Server { .. } => {
                format!("This server does not speak an API that {name} can use.")
            }
        })
}

/// Let `config` use an API key of the tool's own maker instead of a sign-in.
/// The model stays as it was chosen. The returned secret belongs in the
/// environment of the process and nowhere else.
pub fn use_api_key(config: &mut LaunchConfig, key: &str) -> Result<LaunchSecret, String> {
    match config.agent_id {
        AgentId::ClaudeCode => {
            leave_out(config, &OF_ANOTHER_SERVICE);
            // Named, so that no settings file sends this key to another one.
            set(config, "ANTHROPIC_BASE_URL", ANTHROPIC);
            pin_claude_settings(config)?;
        }
        AgentId::Codex => {
            let at = codex_runner_prefix_len(&config.command, &config.args)
                .ok_or("This way to start Codex cannot use an API key.")?;
            let provider = codex_provider("OpenAI", "https://api.openai.com/v1", true);
            config.args.splice(at..at, provider);
        }
        _ => {
            return Err(format!(
                "{} cannot use an API key.",
                config.agent_id.display_name()
            ))
        }
    }
    config.env_vars.remove(MODEL_KEY_ENV);
    config.remove_env.retain(|removed| removed != MODEL_KEY_ENV);
    Ok(LaunchSecret {
        env: MODEL_KEY_ENV,
        value: key.to_owned(),
    })
}

/// Arguments that give Codex a provider of its own for one launch.
fn codex_provider(name: &str, base_url: &str, has_key: bool) -> Vec<String> {
    let provider = format!("model_providers.{CODEX_PROVIDER}");
    let mut settings = vec![
        format!("model_provider={}", toml_text(CODEX_PROVIDER)),
        format!("{provider}.name={}", toml_text(name)),
        format!("{provider}.base_url={}", toml_text(base_url)),
        format!("{provider}.wire_api={}", toml_text("responses")),
    ];
    if has_key {
        settings.push(format!("{provider}.env_key={}", toml_text(MODEL_KEY_ENV)));
    }
    settings
        .into_iter()
        .map(|setting| format!("--config={setting}"))
        .collect()
}

/// Point `config` at `service` with `model`. The returned secret belongs in
/// the environment of the process and nowhere else.
pub fn connect(
    config: &mut LaunchConfig,
    service: &ModelService<'_>,
    key: Option<&str>,
    model: &str,
) -> Result<Option<LaunchSecret>, String> {
    let form = form_for(&config.agent_id, service)?;
    let model = model.trim();
    if model.is_empty() {
        return Err("Choose a model for this account first.".into());
    }
    let key = key.map(str::trim).filter(|key| !key.is_empty());
    let root = match service {
        ModelService::Company(company) => company.url(form),
        ModelService::Server { url, .. } => {
            let url = url.trim().trim_end_matches('/');
            url.strip_suffix("/v1").unwrap_or(url)
        }
    };
    if config.agent_id == AgentId::QwenCode && qwen_sends_elsewhere(config, model, root) {
        return Err(format!(
            "The settings of Qwen Code send {model} to another address. \
             Remove it there, or choose another tool."
        ));
    }
    let secret = |env| {
        Some(LaunchSecret {
            env,
            value: key.unwrap_or(NO_KEY).to_string(),
        })
    };
    let secret = match (&config.agent_id, form) {
        (AgentId::ClaudeCode, _) => {
            leave_out(config, &OF_ANOTHER_SERVICE);
            set(config, "ANTHROPIC_BASE_URL", root);
            // Every role, so nothing asks the server for a Claude model.
            for role in [
                "ANTHROPIC_DEFAULT_FABLE_MODEL",
                "ANTHROPIC_DEFAULT_OPUS_MODEL",
                "ANTHROPIC_DEFAULT_SONNET_MODEL",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                "CLAUDE_CODE_SUBAGENT_MODEL",
            ] {
                set(config, role, model);
            }
            set(config, "API_TIMEOUT_MS", ANSWER_TIMEOUT_MS);
            choose_model(config, model);
            pin_claude_settings(config)?;
            secret(MODEL_KEY_ENV)
        }
        (AgentId::Codex, _) => {
            let at = codex_runner_prefix_len(&config.command, &config.args)
                .ok_or("This way to start Codex cannot be connected to another service.")?;
            let url = match service {
                ModelService::Company(_) => root.to_owned(),
                ModelService::Server { .. } => format!("{root}/v1"),
            };
            let mut provider = codex_provider("gwt", &url, key.is_some());
            if matches!(service, ModelService::Server { .. }) {
                // Codex gives up after 5 quiet minutes and sends it all again.
                provider.push(format!(
                    "--config=model_providers.{CODEX_PROVIDER}.stream_idle_timeout_ms={ANSWER_TIMEOUT_MS}"
                ));
            }
            config.args.splice(at..at, provider);
            choose_model(config, model);
            // A provider of its own never gets the user's sign-in.
            key.and_then(|_| secret(MODEL_KEY_ENV))
        }
        (_, ApiForm::Messages) => {
            set(config, "ANTHROPIC_BASE_URL", root);
            leave_out(config, &["ANTHROPIC_MODEL"]);
            choose_auth_type(config, "anthropic");
            choose_model(config, model);
            secret("ANTHROPIC_API_KEY")
        }
        (_, form) => {
            set(config, "OPENAI_BASE_URL", &format!("{root}/v1"));
            if form == ApiForm::Responses {
                set(config, "OPENAI_WIRE_API", "responses");
            } else {
                leave_out(config, &["OPENAI_WIRE_API"]);
            }
            leave_out(config, &["OPENAI_MODEL", "QWEN_MODEL"]);
            choose_auth_type(config, "openai");
            choose_model(config, model);
            secret("OPENAI_API_KEY")
        }
    };
    if let Some(secret) = &secret {
        // One saved in the environment settings must not win over the key.
        config.env_vars.remove(secret.env);
        config.remove_env.retain(|removed| removed != secret.env);
    }
    config.model = Some(model.to_string());
    Ok(secret)
}

/// What would lead Claude Code to another service, or tell this one of it.
const OF_ANOTHER_SERVICE: [&str; 8] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_VERTEX",
];

/// Claude Code puts the `env` of its settings files over the environment of
/// the process, so an address saved there would take the work to that service.
/// `--settings` outranks the files of the user and of the project. A file
/// cannot remove a variable, only empty it, and must not hold the key.
fn pin_claude_settings(config: &mut LaunchConfig) -> Result<(), String> {
    use serde_json::{Map, Value};
    let env: Map<String, Value> = OF_ANOTHER_SERVICE
        .iter()
        .map(|name| ((*name).to_string(), Value::from("")))
        .chain(
            config
                .env_vars
                .iter()
                .filter(|(name, _)| {
                    *name == "ANTHROPIC_BASE_URL"
                        || *name == "API_TIMEOUT_MS"
                        || *name == "CLAUDE_CODE_SUBAGENT_MODEL"
                        || name.starts_with("ANTHROPIC_DEFAULT_")
                })
                .map(|(name, value)| (name.clone(), Value::from(value.as_str()))),
        )
        .collect();
    edit_claude_settings(config, |settings| {
        settings.insert("env".into(), Value::Object(env));
        settings.insert("apiKeyHelper".into(), Value::from(KEY_HELPER));
    })
    .map_err(|_| NOT_PINNED.into())
}

/// Have this launch of Claude Code tell gwt when a turn ends without `Stop`.
/// `hooks` go beside the hooks of its settings files; Claude Code runs both.
/// A version is told only of the events it knows, and one gwt could not ask of
/// none: a container keeps its own Claude Code.
pub fn report_claude_stops(
    config: &mut LaunchConfig,
    mut hooks: serde_json::Map<String, serde_json::Value>,
) -> std::io::Result<()> {
    let version = config.tool_version.as_deref().unwrap_or_default();
    hooks.retain(|event, _| crate::claude_capabilities::reports_stop(version, event));
    if config.agent_id != AgentId::ClaudeCode
        || config.runtime_target != LaunchRuntimeTarget::Host
        || hooks.is_empty()
    {
        return Ok(());
    }
    edit_claude_settings(config, |settings| {
        settings.insert("hooks".into(), serde_json::Value::Object(hooks));
    })
}

/// The setting in which Claude Code keeps that a person accepted its notice
/// about running without asking (seen with 2.1.358).
pub const BYPASS_ACCEPTED: &str = "skipDangerousModePermissionPrompt";

/// Tell this launch of Claude Code that the person accepted that notice. It
/// holds for this one only: `--settings` is never saved.
pub fn accept_bypass_notice(config: &mut LaunchConfig) -> std::io::Result<()> {
    edit_claude_settings(config, |settings| {
        settings.insert(BYPASS_ACCEPTED.into(), true.into());
    })
}

/// Change what one launch gives Claude Code in its single `--settings`.
fn edit_claude_settings(
    config: &mut LaunchConfig,
    edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> std::io::Result<()> {
    let place = config.args.iter().position(|arg| arg == "--settings");
    let mut settings = match place.and_then(|at| config.args.get(at + 1)) {
        None => serde_json::Map::new(),
        Some(given) if given.trim_start().starts_with('{') => serde_json::from_str(given)?,
        Some(path) => serde_json::from_str(&std::fs::read_to_string(path)?)?,
    };
    edit(&mut settings);
    let json = serde_json::Value::Object(settings).to_string();
    let value = if config.runtime_target == LaunchRuntimeTarget::Host {
        // JSON does not survive every shell of a host launch.
        save_settings(&json)?
    } else {
        json
    };
    if let Some(saved) = place.and_then(|at| config.args.get_mut(at + 1)) {
        *saved = value;
    } else {
        let at = runner_prefix_len(&config.command, &config.args);
        config.args.splice(at..at, ["--settings".into(), value]);
    }
    Ok(())
}

/// Qwen Code prefers an entry for the same model in `modelProviders` of its
/// settings, address and all, to its arguments and its environment.
fn qwen_sends_elsewhere(config: &LaunchConfig, model: &str, root: &str) -> bool {
    let homes = [
        config
            .env_vars
            .get("QWEN_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| gwt_config::env::var_os("QWEN_HOME").map(Into::into))
            .or_else(|| Some(gwt_config::home::user_home()?.join(".qwen"))),
        config.working_dir.as_ref().map(|dir| dir.join(".qwen")),
    ];
    homes
        .into_iter()
        .flatten()
        .filter_map(|home| std::fs::read_to_string(home.join("settings.json")).ok())
        .any(|text| qwen_settings_send_elsewhere(&text, model, root))
}

fn qwen_settings_send_elsewhere(text: &str, model: &str, root: &str) -> bool {
    let Ok(settings) = serde_json::from_str::<serde_json::Value>(text) else {
        // Qwen Code also accepts comments. Without a full reading, a mention
        // of the model is reason enough not to start.
        return text.contains("modelProviders") && text.contains(model);
    };
    let address = |url: &str| {
        let url = url.trim().trim_end_matches('/');
        url.strip_suffix("/v1").unwrap_or(url).to_owned()
    };
    settings["modelProviders"]
        .as_object()
        .into_iter()
        .flat_map(|providers| providers.values())
        .filter_map(serde_json::Value::as_array)
        .flatten()
        .filter(|entry| entry["id"] == model)
        .filter_map(|entry| entry["baseUrl"].as_str())
        .any(|url| address(url) != root)
}

const NOT_PINNED: &str =
    "gwt could not write the settings that keep this work on the chosen service.";

/// Prints the key from the environment of the process. As `ANTHROPIC_API_KEY`
/// Claude Code would first ask the person whether to use the key, on a screen
/// nobody may be looking at.
const KEY_HELPER: &str = if cfg!(windows) {
    "powershell -NoProfile -Command \"[Console]::Out.Write($env:GWT_MODEL_API_KEY)\""
} else {
    "printenv GWT_MODEL_API_KEY"
};

/// One file for each content, so launches at the same time never disagree.
fn save_settings(json: &str) -> std::io::Result<String> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    json.hash(&mut hasher);
    let dir = gwt_core::paths::gwt_home().join("tmp");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("claude-settings-{:016x}.json", hasher.finish()));
    gwt_core::atomic_file::write_atomic_private(&path, json.as_bytes())?;
    Ok(path.display().to_string())
}

fn set(config: &mut LaunchConfig, name: &str, value: &str) {
    config.remove_env.retain(|removed| removed != name);
    config.env_vars.insert(name.into(), value.into());
}

/// Keep a value for another service from reaching this one.
fn leave_out(config: &mut LaunchConfig, names: &[&str]) {
    for name in names {
        config.env_vars.remove(*name);
        if !config.remove_env.iter().any(|removed| removed == name) {
            config.remove_env.push((*name).to_string());
        }
    }
}

/// How far the arguments still belong to a package runner.
fn runner_prefix_len(command: &str, args: &[String]) -> usize {
    let command = command_basename(command).to_ascii_lowercase();
    let runner = command.trim_end_matches(".exe").trim_end_matches(".cmd");
    if !matches!(runner, "npx" | "bunx") {
        return 0;
    }
    let flags = usize::from(args.first().is_some_and(|arg| arg == "--yes"));
    (flags + 1).min(args.len())
}

/// Qwen Code reads the address and the key from the environment, but which
/// API it speaks from its settings, unless the launch says so.
fn choose_auth_type(config: &mut LaunchConfig, auth_type: &str) {
    let at = runner_prefix_len(&config.command, &config.args);
    config
        .args
        .splice(at..at, ["--auth-type".into(), auth_type.into()]);
}

fn toml_text(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

/// Replace the model argument, or add it before the first prompt.
fn choose_model(config: &mut LaunchConfig, model: &str) {
    let args = &mut config.args;
    if let Some(at) = args.iter().position(|arg| arg == "--model") {
        if let Some(value) = args.get_mut(at + 1) {
            *value = model.to_string();
            return;
        }
    }
    if let Some(arg) = args.iter_mut().find(|arg| arg.starts_with("--model=")) {
        *arg = format!("--model={model}");
        return;
    }
    let at = match config.agent_id {
        AgentId::Codex => codex_runner_prefix_len(&config.command, args).unwrap_or(0),
        _ => runner_prefix_len(&config.command, args),
    };
    args.insert(at, format!("--model={model}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentLaunchBuilder;

    const KEY: &str = "sk-very-secret";
    const LOCAL: &str = "http://127.0.0.1:1234";

    /// What Claude Code is told to read before the files of the user.
    fn pinned(config: &LaunchConfig) -> serde_json::Value {
        let at: Vec<_> = (0..config.args.len())
            .filter(|at| config.args[*at] == "--settings")
            .collect();
        assert_eq!(at.len(), 1, "one --settings: {:?}", config.args);
        let given = &config.args[at[0] + 1];
        let text = match config.runtime_target {
            LaunchRuntimeTarget::Host => std::fs::read_to_string(given).unwrap(),
            LaunchRuntimeTarget::Docker => given.clone(),
        };
        assert!(!text.contains(KEY), "the key is never in a file");
        serde_json::from_str(&text).unwrap()
    }

    /// Claude Code puts the `env` of its settings files over the environment
    /// it was started with (docs env-vars, seen with 2.1.358).
    #[test]
    fn an_address_in_the_users_own_settings_does_not_win_over_the_chosen_server() {
        for (target, fast) in [
            (LaunchRuntimeTarget::Host, false),
            (LaunchRuntimeTarget::Host, true),
            (LaunchRuntimeTarget::Docker, true),
        ] {
            let mut config = AgentLaunchBuilder::new(AgentId::ClaudeCode)
                .fast_mode(fast)
                .runtime_target(target)
                .build();
            let messages = server(&[ApiForm::Messages]);
            let secret = connect(&mut config, &messages, Some(KEY), "qwen3-coder")
                .unwrap()
                .unwrap();
            assert_eq!(secret.env, MODEL_KEY_ENV);
            let settings = pinned(&config);
            let env = &settings["env"];
            assert_eq!(env["ANTHROPIC_BASE_URL"], LOCAL);
            assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "qwen3-coder");
            assert_eq!(env["CLAUDE_CODE_SUBAGENT_MODEL"], "qwen3-coder");
            for other in OF_ANOTHER_SERVICE {
                assert_eq!(env[other], "", "{other}");
            }
            assert!(settings["apiKeyHelper"]
                .as_str()
                .unwrap()
                .contains(MODEL_KEY_ENV));
            assert_eq!(settings.get("fastMode").is_some(), fast);
        }
    }

    /// Claude Code before 2.1.101 ignores settings with an event it does not
    /// know, so a version is given only the ones it has.
    #[test]
    fn a_claude_is_asked_to_report_only_the_stops_it_knows() {
        let hooks = || {
            let value = serde_json::json!({
                "StopFailure": [{"matcher": "*"}],
                "Interrupt": [{"matcher": "*"}],
            });
            value.as_object().unwrap().clone()
        };
        let launch = |version: Option<&str>, target, fast| {
            let mut config = AgentLaunchBuilder::new(AgentId::ClaudeCode)
                .fast_mode(fast)
                .runtime_target(target)
                .build();
            config.tool_version = version.map(str::to_owned);
            config
        };
        for (version, target) in [
            (Some("2.1.77"), LaunchRuntimeTarget::Host),
            (Some("installed"), LaunchRuntimeTarget::Host),
            (None, LaunchRuntimeTarget::Host),
            (Some("2.1.358"), LaunchRuntimeTarget::Docker),
        ] {
            let mut config = launch(version, target, false);
            let before = config.args.clone();
            report_claude_stops(&mut config, hooks()).unwrap();
            assert_eq!(config.args, before, "{version:?}");
        }
        for (version, interrupts) in [
            ("2.1.78", false),
            ("2.1.334", false),
            ("2.1.335", true),
            ("2.1.358", true),
        ] {
            for fast in [false, true] {
                let mut config = launch(Some(version), LaunchRuntimeTarget::Host, fast);
                report_claude_stops(&mut config, hooks()).unwrap();
                let settings = pinned(&config);
                assert_eq!(settings["hooks"]["StopFailure"][0]["matcher"], "*");
                assert_eq!(settings["hooks"]["Interrupt"].is_array(), interrupts);
                assert_eq!(settings.get("fastMode").is_some(), fast);
            }
        }
        // The address of a chosen server stays pinned.
        let mut config = launch(Some("2.1.358"), LaunchRuntimeTarget::Host, false);
        let messages = server(&[ApiForm::Messages]);
        connect(&mut config, &messages, Some(KEY), "qwen3-coder").unwrap();
        report_claude_stops(&mut config, hooks()).unwrap();
        let settings = pinned(&config);
        assert_eq!(settings["env"]["ANTHROPIC_BASE_URL"], LOCAL);
        assert!(settings["hooks"]["StopFailure"].is_array());
    }

    fn started(agent: AgentId) -> LaunchConfig {
        let mut config = AgentLaunchBuilder::new(agent).model("opus").build();
        config
            .env_vars
            .insert("ANTHROPIC_API_KEY".into(), "of-another-service".into());
        config
    }

    fn server(forms: &'static [ApiForm]) -> ModelService<'static> {
        ModelService::Server {
            url: "http://127.0.0.1:1234/v1/",
            forms,
        }
    }

    /// The arguments and the values on record never hold the key.
    fn assert_key_is_apart(config: &LaunchConfig, secret: Option<&LaunchSecret>) {
        let on_record = serde_json::to_string(config).unwrap();
        assert!(!on_record.contains(KEY));
        assert!(!format!("{secret:?}").contains(KEY));
    }

    #[test]
    fn claude_code_gets_the_address_the_model_and_the_key_of_the_account_only() {
        let mut config = started(AgentId::ClaudeCode);
        let secret = connect(
            &mut config,
            &server(&[ApiForm::Messages]),
            Some(KEY),
            "qwen3-coder",
        )
        .unwrap();
        let env = |name: &str| config.env_vars.get(name).map(String::as_str);
        assert_eq!(env("ANTHROPIC_BASE_URL"), Some(LOCAL), "without /v1");
        assert_eq!(env("ANTHROPIC_DEFAULT_HAIKU_MODEL"), Some("qwen3-coder"));
        assert_eq!(env("CLAUDE_CODE_SUBAGENT_MODEL"), Some("qwen3-coder"));
        assert_eq!(env("ANTHROPIC_API_KEY"), None);
        assert!(config
            .remove_env
            .contains(&"CLAUDE_CODE_OAUTH_TOKEN".into()));
        assert!(config
            .args
            .windows(2)
            .any(|pair| pair == ["--model", "qwen3-coder"]));
        assert_key_is_apart(&config, secret.as_ref());
        let secret = secret.unwrap();
        assert_eq!((secret.env, secret.value.as_str()), (MODEL_KEY_ENV, KEY));

        // Without a key, the server must not be sent the user's own sign-in.
        let mut config = started(AgentId::ClaudeCode);
        let secret = connect(&mut config, &server(&[ApiForm::Messages]), None, "m").unwrap();
        assert_eq!(secret.unwrap().value, NO_KEY);
    }

    #[test]
    fn codex_gets_a_provider_for_this_launch_alone() {
        let mut config = started(AgentId::Codex);
        config.command = "npx".into();
        config
            .args
            .splice(0..0, ["--yes".into(), "@openai/codex@latest".into()]);
        let secret = connect(
            &mut config,
            &ModelService::Company(OtherCompany::ZAi),
            Some(KEY),
            "glm-5.4",
        )
        .unwrap();
        assert_eq!(config.args[1], "@openai/codex@latest");
        assert_eq!(
            config.args[2..7],
            [
                r#"--config=model_provider="gwt-connection""#,
                r#"--config=model_providers.gwt-connection.name="gwt""#,
                r#"--config=model_providers.gwt-connection.base_url="https://api.z.ai/api/v1""#,
                r#"--config=model_providers.gwt-connection.wire_api="responses""#,
                r#"--config=model_providers.gwt-connection.env_key="GWT_MODEL_API_KEY""#,
            ]
        );
        assert!(config.args.contains(&"--model=glm-5.4".to_string()));
        let waits = "--config=model_providers.gwt-connection.stream_idle_timeout_ms=3000000";
        assert!(!config.args.contains(&waits.to_string()));
        assert_key_is_apart(&config, secret.as_ref());
        assert_eq!(secret.unwrap().env, MODEL_KEY_ENV);

        let mut config = started(AgentId::Codex);
        config.command = "codex".into();
        let service = server(&[ApiForm::Responses]);
        assert_eq!(connect(&mut config, &service, None, "m").unwrap(), None);
        assert!(!config.args.iter().any(|arg| arg.contains("env_key")));
        // A model on this computer can be quiet for minutes before it answers.
        assert!(
            config.args.contains(&waits.to_string()),
            "{:?}",
            config.args
        );
    }

    #[test]
    fn each_company_is_reached_at_the_addresses_its_guide_names() {
        for (company, messages, responses) in [
            (
                OtherCompany::ZAi,
                "https://api.z.ai/api/anthropic",
                "https://api.z.ai/api/v1",
            ),
            (
                OtherCompany::DeepSeek,
                "https://api.deepseek.com/anthropic",
                "https://api.deepseek.com",
            ),
            (
                OtherCompany::Moonshot,
                "https://api.moonshot.ai/anthropic",
                "https://api.moonshot.ai/v1",
            ),
        ] {
            assert_eq!(OtherCompany::from_id(company.id()), Some(company));
            let service = ModelService::Company(company);
            let mut claude = started(AgentId::ClaudeCode);
            let secret = connect(&mut claude, &service, Some(KEY), "m").unwrap();
            assert_eq!(claude.env_vars["ANTHROPIC_BASE_URL"], messages);
            assert_key_is_apart(&claude, secret.as_ref());
            let mut codex = started(AgentId::Codex);
            codex.command = "codex".into();
            let secret = connect(&mut codex, &service, Some(KEY), "m").unwrap();
            let address =
                format!(r#"--config=model_providers.gwt-connection.base_url="{responses}""#);
            assert!(codex.args.contains(&address), "{:?}", codex.args);
            assert_key_is_apart(&codex, secret.as_ref());
        }
        assert_eq!(OtherCompany::from_id("someone-else"), None);
    }

    #[test]
    fn qwen_code_speaks_the_form_the_server_offers() {
        for (forms, auth_type, wire_api, key_env) in [
            (
                &[ApiForm::ChatCompletions, ApiForm::Responses][..],
                "openai",
                None,
                "OPENAI_API_KEY",
            ),
            (
                &[ApiForm::Responses][..],
                "openai",
                Some("responses"),
                "OPENAI_API_KEY",
            ),
            (
                &[ApiForm::Messages][..],
                "anthropic",
                None,
                "ANTHROPIC_API_KEY",
            ),
        ] {
            let mut config = started(AgentId::QwenCode);
            config.command = "qwen".into();
            let service = ModelService::Server { url: LOCAL, forms };
            let secret = connect(&mut config, &service, Some(KEY), "qwen3-coder").unwrap();
            assert_eq!(config.args[..2], ["--auth-type", auth_type]);
            assert_eq!(
                config.env_vars.get("OPENAI_WIRE_API").map(String::as_str),
                wire_api
            );
            assert_key_is_apart(&config, secret.as_ref());
            assert_eq!(secret.unwrap().env, key_env);
        }
    }

    #[test]
    fn qwen_code_is_not_started_when_its_own_settings_send_the_model_elsewhere() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join(".qwen")).unwrap();
        let start = |settings: &str| {
            std::fs::write(project.path().join(".qwen/settings.json"), settings).unwrap();
            let mut config = started(AgentId::QwenCode);
            config.working_dir = Some(project.path().into());
            let before = config.args.clone();
            let result = connect(
                &mut config,
                &server(&[ApiForm::ChatCompletions]),
                Some(KEY),
                "qwen3-coder",
            );
            assert!(result.is_ok() || config.args == before);
            result.map(|_| ())
        };
        let entry = |id: &str, url: &str| {
            format!(r#"{{"modelProviders":{{"openai":[{{"id":"{id}","baseUrl":"{url}"}}]}}}}"#)
        };
        let elsewhere = entry("qwen3-coder", "https://example.com/v1");
        let reason = start(&elsewhere).unwrap_err();
        assert!(reason.contains("another address"), "{reason}");
        assert!(!reason.contains("example.com"), "{reason}");
        assert!(start(&format!("// mine\n{elsewhere}")).is_err());
        for harmless in [
            entry("qwen3-coder", "http://127.0.0.1:1234/v1"),
            entry("another-model", "https://example.com/v1"),
            r#"{"modelProviders":{"openai":[{"id":"qwen3-coder"}]}}"#.into(),
            "{}".into(),
        ] {
            assert_eq!(start(&harmless), Ok(()), "{harmless}");
        }
    }

    #[test]
    fn a_pair_without_a_way_to_connect_is_refused_and_changes_nothing() {
        for (agent, service) in [
            (AgentId::QwenCode, ModelService::Company(OtherCompany::ZAi)),
            (AgentId::GrokBuild, ModelService::Company(OtherCompany::ZAi)),
            (AgentId::Codex, server(&[ApiForm::ChatCompletions])),
            (AgentId::ClaudeCode, server(&[])),
        ] {
            let before = started(agent);
            let mut config = before.clone();
            assert!(connect(&mut config, &service, Some(KEY), "m").is_err());
            assert_eq!(
                serde_json::to_string(&config.args).unwrap(),
                serde_json::to_string(&before.args).unwrap()
            );
            assert_eq!(config.env_vars, before.env_vars);
        }
        let mut config = started(AgentId::ClaudeCode);
        assert!(connect(
            &mut config,
            &ModelService::Company(OtherCompany::ZAi),
            Some(KEY),
            " "
        )
        .is_err());
    }

    #[test]
    fn claude_code_reads_the_key_of_its_maker_through_a_helper() {
        for fast in [false, true] {
            let mut config = AgentLaunchBuilder::new(AgentId::ClaudeCode)
                .model("opus")
                .fast_mode(fast)
                .build();
            let secret = use_api_key(&mut config, KEY).unwrap();
            assert_eq!((secret.env, secret.value.as_str()), (MODEL_KEY_ENV, KEY));
            assert_key_is_apart(&config, Some(&secret));
            let settings = pinned(&config);
            assert_eq!(settings["apiKeyHelper"], KEY_HELPER);
            assert_eq!(settings.get("fastMode").is_some(), fast);
            // An address in the user's own settings would get the key.
            assert_eq!(settings["env"]["ANTHROPIC_BASE_URL"], ANTHROPIC);
            for other in OF_ANOTHER_SERVICE {
                assert_eq!(settings["env"][other], "", "{other}");
                assert!(config.remove_env.contains(&other.into()), "{other}");
            }
            assert!(config.args.iter().any(|arg| arg.contains("opus")));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_helper_prints_the_key_and_nothing_else() {
        let request = gwt_core::process::ProcessPlanRequest::new("sh")
            .args(["-c", KEY_HELPER])
            .env(MODEL_KEY_ENV, KEY);
        let output = gwt_core::process::resolved_command(request)
            .unwrap()
            .output()
            .unwrap();
        assert_eq!(output.stdout.trim_ascii(), KEY.as_bytes());
    }

    #[test]
    fn codex_uses_the_key_of_its_maker_for_this_launch_only() {
        let mut config = started(AgentId::Codex);
        let secret = use_api_key(&mut config, KEY).unwrap();
        assert_eq!(secret.env, MODEL_KEY_ENV);
        assert_key_is_apart(&config, Some(&secret));
        let at = codex_runner_prefix_len(&config.command, &config.args).unwrap();
        assert_eq!(
            config.args[at..at + 5],
            [
                r#"--config=model_provider="gwt-connection""#,
                r#"--config=model_providers.gwt-connection.name="OpenAI""#,
                r#"--config=model_providers.gwt-connection.base_url="https://api.openai.com/v1""#,
                r#"--config=model_providers.gwt-connection.wire_api="responses""#,
                r#"--config=model_providers.gwt-connection.env_key="GWT_MODEL_API_KEY""#,
            ]
        );
        assert!(config.args.iter().any(|arg| arg.contains("opus")));
        let mut other = started(AgentId::GrokBuild);
        assert!(use_api_key(&mut other, KEY).is_err());
    }
}
