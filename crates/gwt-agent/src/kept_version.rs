//! One version of a tool kept for the agents gwt starts (tools-and-accounts
//! FR-040).
//!
//! The version is a copy of gwt's own under `~/.gwt/tools`, found first on the
//! `PATH` of what gwt starts. The person's own installation and settings are
//! not touched, so what they start outside gwt stays as it was, and letting the
//! version go brings back exactly what was there.

use std::{collections::HashMap, path::PathBuf};

use crate::types::{AgentId, BuiltinAgentDescriptor};

/// How gwt gets one version of a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptRoute {
    /// The npm package its maker publishes every version of.
    pub package: &'static str,
    /// The variable that stops the tool's own update, as its maker documents.
    /// `None` where it has none, or does not update itself.
    pub update_off: Option<(&'static str, &'static str)>,
}

/// `None` for a tool whose earlier versions gwt cannot install, that leaves them
/// by itself, or that may not read what a newer version saved.
pub fn kept_route(descriptor: &BuiltinAgentDescriptor) -> Option<KeptRoute> {
    let update_off = match descriptor.id {
        AgentId::ClaudeCode => Some(("DISABLE_AUTOUPDATER", "1")),
        AgentId::OpenCode => Some(("OPENCODE_DISABLE_AUTOUPDATE", "true")),
        AgentId::Copilot => {
            return Some(KeptRoute {
                package: "@github/copilot",
                update_off: Some(("COPILOT_AUTO_UPDATE", "false")),
            })
        }
        // It only offers its update, and gwt starts it without the offer.
        AgentId::Codex => None,
        // The install step of every Grok Build package takes the person's own
        // grok over: `~/.grok/bin/grok` becomes the version that is installed,
        // earlier ones go, and `~/.grok/config.toml` names npm as the installer.
        AgentId::GrokBuild => return None,
        // Qwen Code too: any copy of it fetches the newest version when it
        // starts and runs that one from then on. Its maker names only a setting
        // of the person's to stop that.
        _ => return None,
    };
    descriptor
        .distribution
        .npm_package()
        .map(|package| KeptRoute {
            package,
            update_off,
        })
}

/// Where gwt puts its copies of one tool.
pub fn kept_versions_directory(tool: &str) -> PathBuf {
    gwt_core::paths::gwt_home().join("tools").join(tool)
}

/// The npm prefix that holds `version` of `tool`. `None` unless `version` names
/// one exact version, so that nothing else becomes a path.
pub fn kept_directory(tool: &str, version: &str) -> Option<PathBuf> {
    semver::Version::parse(version).ok()?;
    crate::builtin_agent_descriptor_for_command(tool)?;
    Some(kept_versions_directory(tool).join(version))
}

/// Makes `env` start `version` of `tool` where it starts that tool. Nothing
/// changes when gwt has no copy of it.
pub fn use_kept_version(env: &mut HashMap<String, String>, tool: &str, version: &str) -> bool {
    kept_directory(tool, version).is_some_and(|prefix| use_copy(env, tool, prefix))
}

/// [`use_kept_version`] for the copy in `prefix`, wherever that is.
pub fn use_copy(env: &mut HashMap<String, String>, tool: &str, prefix: PathBuf) -> bool {
    let Some(route) = crate::builtin_agent_descriptor_for_command(tool).and_then(kept_route) else {
        return false;
    };
    // Where `npm install --global --prefix` puts the commands.
    let commands = if cfg!(windows) {
        prefix
    } else {
        prefix.join("bin")
    };
    if !commands.is_dir() {
        return false;
    }
    let path = env.get("PATH").cloned().unwrap_or_default();
    let entries = std::iter::once(commands).chain(std::env::split_paths(&path));
    let Ok(path) = std::env::join_paths(entries) else {
        return false;
    };
    env.insert("PATH".into(), path.to_string_lossy().into_owned());
    if let Some((name, value)) = route.update_off {
        env.insert(name.into(), value.into());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    #[test]
    fn only_one_exact_version_of_a_known_tool_becomes_a_path() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        assert!(kept_directory("codex", "0.160.0")
            .unwrap()
            .ends_with("tools/codex/0.160.0"));
        for (tool, version) in [
            ("codex", "../../0.160.0"),
            ("codex", "latest"),
            ("codex", ""),
            ("../codex", "0.160.0"),
        ] {
            assert_eq!(kept_directory(tool, version), None, "{tool} {version}");
        }
    }

    #[test]
    fn a_kept_version_is_found_first_and_does_not_update_itself() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let own = std::env::join_paths([home.path().join("own")]).unwrap();
        let before = HashMap::from([("PATH".to_string(), own.to_string_lossy().into_owned())]);
        let mut env = before.clone();
        assert!(!use_kept_version(&mut env, "claude", "2.1.300"));
        assert_eq!(env, before, "without a copy nothing changes");

        let prefix = kept_directory("claude", "2.1.300").unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        assert!(use_kept_version(&mut env, "claude", "2.1.300"));
        let first = std::env::split_paths(&env["PATH"]).next().unwrap();
        assert!(first.starts_with(&prefix), "{first:?}");
        assert!(env["PATH"].ends_with(&before["PATH"]));
        assert_eq!(env["DISABLE_AUTOUPDATER"], "1");
    }

    #[test]
    fn tools_without_a_safe_way_back_have_no_route() {
        for descriptor in crate::builtin_agent_descriptors() {
            let expected = !matches!(
                descriptor.command,
                "agy" | "grok" | "openclaw" | "hermes" | "muse" | "qwen" | "zcode"
            );
            assert_eq!(
                kept_route(descriptor).is_some(),
                expected,
                "{}",
                descriptor.command
            );
        }
    }
}
