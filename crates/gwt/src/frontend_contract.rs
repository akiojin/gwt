//! The ChatGPT plan behind a tool that has no contract of its own (Issue #9052,
//! the frontend-tools-alignment specification, FR-002).
//!
//! Hermes Agent, OpenClaw and OpenCode run on whatever their user connected
//! them to. OpenAI lets each of them use a ChatGPT plan, which is the plan
//! Codex runs on: the same models and the same limits. Then gwt starts the
//! model of the work's level there too. Any other provider may bill by use or
//! offer models gwt does not know, so the tool's own settings decide.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use gwt_agent::AgentId;

/// The tool whose plan and limits the frontend shares.
const SHARED_WITH: &str = "codex";

type Stamp = Option<(SystemTime, u64)>;
type Read = (PathBuf, [Stamp; 2], Option<&'static str>);

/// The provider `tool` names its ChatGPT plan by, when that is what the user
/// connected it to.
pub(crate) fn chatgpt_provider(tool: &AgentId) -> Option<&'static str> {
    // Asked for each environment at every start; the files rarely change.
    static CACHE: Mutex<Vec<(String, Read)>> = Mutex::new(Vec::new());
    if !matches!(tool, AgentId::Hermes | AgentId::OpenCode) {
        return None;
    }
    let home = crate::execution_environments::home_dir()?;
    let sign_ins = open_code_sign_ins(&home);
    let settings = crate::execution_environments::tool_settings_path(tool.command(), &home)?;
    let stamps = [stamp(&settings), stamp(&sign_ins)];
    let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((_, (path, known, provider))) =
        cache.iter().find(|(known, _)| known == tool.command())
    {
        if *path == settings && *known == stamps {
            return *provider;
        }
    }
    let provider = read(tool, &home, &sign_ins);
    cache.retain(|(known, _)| known != tool.command());
    cache.push((tool.command().to_string(), (settings, stamps, provider)));
    provider
}

/// The tool that counts the limits `tool` runs under: Codex for a frontend on
/// the ChatGPT plan, otherwise itself.
pub(crate) fn limits_of(tool: &str) -> &str {
    let shared =
        gwt_agent::resolve_agent_id(tool).is_some_and(|tool| chatgpt_provider(&tool).is_some());
    if shared {
        SHARED_WITH
    } else {
        tool
    }
}

fn stamp(path: &Path) -> Stamp {
    let file = fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

fn open_code_sign_ins(home: &Path) -> PathBuf {
    gwt_core::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map_or_else(|| home.join(".local/share"), PathBuf::from)
        .join("opencode/auth.json")
}

fn read(tool: &AgentId, home: &Path, sign_ins: &Path) -> Option<&'static str> {
    let settings = crate::execution_environments::read_tool_settings(tool.command(), home);
    let provider = settings
        .values
        .into_iter()
        .find(|value| value.label == "Provider")?
        .value;
    match (tool, provider.as_str()) {
        (AgentId::Hermes, "openai-codex") => Some("openai-codex"),
        // OpenCode calls an API key and the plan by the same name. Only how
        // the user signed in tells them apart, and a key is billed by use.
        (AgentId::OpenCode, "openai") => {
            let sign_ins: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(sign_ins).ok()?).ok()?;
            (sign_ins.pointer("/openai/type")?.as_str()? == "oauth").then_some("openai")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn only_a_chatgpt_plan_gives_a_frontend_the_models_of_codex() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let sign_ins = home.join(".local/share/opencode/auth.json");
        let provider = |tool: AgentId| read(&tool, home, &sign_ins);

        assert_eq!(provider(AgentId::Hermes), None, "nothing is set up");
        write(
            home.join(".hermes/config.yaml"),
            "model:\n  provider: openai-codex\n  default: gpt-6.1-sol\n",
        );
        assert_eq!(provider(AgentId::Hermes), Some("openai-codex"));
        write(
            home.join(".hermes/config.yaml"),
            "model:\n  provider: anthropic\n  default: claude-opus-5-6\n",
        );
        assert_eq!(provider(AgentId::Hermes), None, "billed by use");

        write(
            home.join(".config/opencode/opencode.json"),
            r#"{"model":"openai/gpt-6.1-sol"}"#,
        );
        assert_eq!(provider(AgentId::OpenCode), None, "not signed in");
        write(sign_ins.clone(), r#"{"openai":{"type":"api"}}"#);
        assert_eq!(provider(AgentId::OpenCode), None, "an API key is billed");
        write(sign_ins.clone(), r#"{"openai":{"type":"oauth"}}"#);
        assert_eq!(provider(AgentId::OpenCode), Some("openai"));
    }
}
