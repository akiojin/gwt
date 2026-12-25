//! Direct command forms that a repository bans for Codex (#8670, ruling 76).
//!
//! A repository opts in with a tracked [`DECLARATION`]; without that file
//! nothing is banned, so gwt imposes none of this on other projects. The check
//! matches the command text as typed and exists to prevent accidents. Shell
//! composition, indirect reads and other tools stay out of scope.

use std::{io::ErrorKind, path::Path, sync::LazyLock};

use regex::Regex;
use serde::Deserialize;

use super::HookOutput;

/// Tracked in the repository that wants the bans.
const DECLARATION: &str = ".codex/gwt-direct-bans.json";

const BANS: [&str; 4] = ["ENV", "RESET", "CLEAN", "STASH"];

#[derive(Deserialize)]
struct Declaration {
    bans: Vec<String>,
}

/// The refusal for a Codex `PreToolUse` payload, if the repository at `root`
/// bans that command.
pub(super) fn evaluate(input: &str, root: &Path) -> Option<HookOutput> {
    #[derive(Deserialize)]
    struct Payload {
        /// Only Codex names the turn a tool call belongs to.
        turn_id: Option<String>,
        tool_name: Option<String>,
        tool_input: Option<serde_json::Value>,
    }
    let payload: Payload = serde_json::from_str(input).ok()?;
    payload.turn_id?;
    if payload.tool_name.as_deref() != Some("Bash") {
        return None;
    }
    let ban = direct_ban(payload.tool_input?.get("command")?.as_str()?)?;
    declares(root, ban).then(|| {
        HookOutput::pre_tool_use_permission(
            format!("gwt DENY-{ban} (AGENTS.md)"),
            "This repository bans the command in this form.",
        )
    })
}

/// A declaration that can't be read keeps every ban: the repository asked for
/// them, and a typo must not switch them off.
fn declares(root: &Path, ban: &str) -> bool {
    match std::fs::read_to_string(root.join(DECLARATION)) {
        Ok(text) => serde_json::from_str::<Declaration>(&text).map_or(true, |declaration| {
            declaration.bans.iter().any(|b| b == ban)
        }),
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

fn direct_ban(command: &str) -> Option<&'static str> {
    static FORMS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
        [
            // One literal file operand, optionally quoted as a whole.
            r#"^cat[ \t]+(?:'(?:[^']*/)?\.env(?:\.local|\.production)?'|"(?:[^"]*/)?\.env(?:\.local|\.production)?"|(?:[^\s'"]*/)?\.env(?:\.local|\.production)?)$"#,
            r"^git[ \t]+reset[ \t]+--hard(?:[ \t]|$)",
            // An option following the force flag may be a dry run.
            r"^git[ \t]+clean[ \t]+-(?:f|df|fd)(?:[ \t]+--(?:[ \t]|$)|$)",
            r"^git[ \t]+stash[ \t]+drop(?:[ \t]|$)",
        ]
        .map(|form| Regex::new(form).expect("valid direct ban"))
    });
    let command = command.trim();
    BANS.into_iter()
        .zip(FORMS.iter())
        .find_map(|(ban, form)| form.is_match(command).then_some(ban))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same examples check the helper script this replaces, in
    /// `scripts/check-deny-rules.test.mjs`.
    #[derive(Deserialize)]
    struct Examples {
        denied: std::collections::BTreeMap<String, Vec<String>>,
        allowed: Vec<String>,
    }

    fn examples() -> Examples {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/codex_direct_bans.json"
        ))
        .unwrap()
    }

    fn payload(command: &str) -> serde_json::Value {
        serde_json::json!({
            "turn_id": "t", "tool_name": "Bash", "tool_input": {"command": command}
        })
    }

    fn repository(declaration: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if let Some(text) = declaration {
            std::fs::create_dir(dir.path().join(".codex")).unwrap();
            std::fs::write(dir.path().join(DECLARATION), text).unwrap();
        }
        dir
    }

    #[test]
    fn the_shared_examples_are_refused_or_allowed() {
        let repo = repository(Some(r#"{"bans":["ENV","RESET","CLEAN","STASH"]}"#));
        let examples = examples();
        assert_eq!(examples.denied.len(), BANS.len());
        for (ban, commands) in &examples.denied {
            for command in commands {
                let Some(HookOutput::PreToolUsePermission { deny_reason, .. }) =
                    evaluate(&payload(command).to_string(), repo.path())
                else {
                    panic!("expected a refusal: {command}");
                };
                assert!(deny_reason.contains(&format!("DENY-{ban}")), "{command}");
            }
        }
        for command in &examples.allowed {
            assert_eq!(
                evaluate(&payload(command).to_string(), repo.path()),
                None,
                "{command}"
            );
        }
    }

    #[test]
    fn only_codex_shell_calls_in_a_declaring_repository_are_refused() {
        let call = payload("git reset --hard");
        for (declaration, refused) in [
            (None, false),
            (Some(r#"{"bans":["ENV"]}"#), false),
            (Some(r#"{"bans":["RESET"]}"#), true),
            (Some("{"), true),
        ] {
            let repo = repository(declaration);
            assert_eq!(
                evaluate(&call.to_string(), repo.path()).is_some(),
                refused,
                "{declaration:?}"
            );
        }
        let repo = repository(Some(r#"{"bans":["RESET"]}"#));
        let mut other_cli = call.clone();
        other_cli.as_object_mut().unwrap().remove("turn_id");
        let mut other_tool = call;
        other_tool["tool_name"] = "other".into();
        for call in [other_cli, other_tool] {
            assert_eq!(evaluate(&call.to_string(), repo.path()), None, "{call}");
        }
    }
}
