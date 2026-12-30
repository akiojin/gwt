//! gwt's plugin for Antigravity CLI, in the worktree it works in.
//!
//! Antigravity loads every folder below `.agents/plugins/` with the hooks and
//! skills in it. gwt writes one folder of its own there, so it never touches a
//! hook or a skill of the project's.

use std::{
    io,
    path::{Path, PathBuf},
};

use serde_json::{json, Value};

use crate::settings_local::{gwt_hook_bin_path, posix_shell_quote, write_settings_atomically};

pub(crate) const PLUGIN_ROOT: &str = ".agents/plugins/gwt";
const MANIFEST: &str = "plugin.json";
const HOOKS: &str = "hooks.json";
const HOOK_SECONDS: u32 = 30;

pub(crate) fn paths(worktree: &Path) -> [PathBuf; 2] {
    [MANIFEST, HOOKS].map(|name| worktree.join(PLUGIN_ROOT).join(name))
}

pub fn generate_antigravity_plugin(worktree: &Path) -> io::Result<()> {
    let [manifest_path, hooks_path] = paths(worktree);
    let manifest = json!({
        "name": "gwt",
        "description": "Tells gwt what the agent does and checks its commands. gwt writes this folder.",
    });
    write_settings_atomically(&manifest_path, &manifest)?;
    write_settings_atomically(&hooks_path, &hooks(&gwt_hook_bin_path()))
}

fn hooks(bin: &str) -> Value {
    let hook = |event: &str| json!({ "type": "command", "command": hook_command(bin, event, cfg!(windows)), "timeout": HOOK_SECONDS });
    // These two take a matcher; the others are listed as they are.
    let of_every_tool = |event: &str| json!([{ "matcher": "*", "hooks": [hook(event)] }]);
    json!({ "gwt": {
        "SessionStart": [hook("SessionStart")],
        "PreInvocation": [hook("PreInvocation")],
        "PreToolUse": of_every_tool("PreToolUse"),
        "PostToolUse": of_every_tool("PostToolUse"),
        "Stop": [hook("Stop")],
    } })
}

/// Antigravity runs a hook through `sh`, and through `cmd.exe` on Windows,
/// where a command has no short way to fall back when a variable is missing.
fn hook_command(bin: &str, event: &str, windows: bool) -> String {
    let command = if windows {
        format!("\"{bin}\"")
    } else {
        let bin = posix_shell_quote(bin);
        format!(
            "gwt_bin=\"${{GWT_BIN_PATH:-}}\"; [ -n \"$gwt_bin\" ] || gwt_bin={bin}; \"$gwt_bin\""
        )
    };
    format!("{command} hook provider-event antigravity {event}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plugin_has_a_hook_for_every_event_gwt_listens_to() {
        let worktree = tempfile::tempdir().unwrap();
        generate_antigravity_plugin(worktree.path()).unwrap();
        let read = |name: &str| -> Value {
            let path = worktree.path().join(PLUGIN_ROOT).join(name);
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
        };
        assert_eq!(read("plugin.json")["name"], "gwt");
        let hooks = &read("hooks.json")["gwt"];
        for event in [
            "SessionStart",
            "PreInvocation",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ] {
            let first = &hooks[event][0];
            let hook = if first["matcher"] == "*" {
                &first["hooks"][0]
            } else {
                first
            };
            let command = hook["command"].as_str().unwrap();
            let asked = format!("hook provider-event antigravity {event}");
            assert!(command.ends_with(&asked), "{command}");
        }
    }

    #[test]
    fn a_command_finds_gwt_in_either_shell() {
        let windows = hook_command(r"C:\Program Files\gwt\gwtd.exe", "Stop", true);
        assert_eq!(
            windows,
            r#""C:\Program Files\gwt\gwtd.exe" hook provider-event antigravity Stop"#
        );
        #[cfg(unix)]
        {
            let run = |given: Option<&str>| {
                let command = hook_command("echo", "Stop", false);
                let mut sh = gwt_core::process::hidden_command("sh");
                sh.args(["-c", &command]).env_remove("GWT_BIN_PATH");
                if let Some(bin) = given {
                    sh.env("GWT_BIN_PATH", bin);
                }
                String::from_utf8(sh.output().unwrap().stdout).unwrap()
            };
            assert_eq!(run(None), "hook provider-event antigravity Stop\n");
            assert_eq!(run(Some("true")), "");
        }
    }
}
