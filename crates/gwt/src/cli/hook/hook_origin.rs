//! Which CLI a hook event came from.
//!
//! A CLI started from inside a session inherits the session's environment, so
//! `GWT_SESSION_ID` alone never proves that an event belongs to that session
//! (specs/skills/hook-registration-ownership.md FR-022, FR-026). The process
//! chain between this hook and the recorded child of the session shows whether
//! another CLI sits in between.

use std::path::PathBuf;

use gwt_agent::SessionRuntimeState;

use super::identity::RawHookEvent;

/// The CLI started inside the session that sent this event, or `None` when the
/// event is the session's own, or when nothing shows otherwise.
pub(super) fn nested_agent(input: &str) -> Option<&'static str> {
    let session_id = super::identity::GwtSessionId::from_env()?;
    let runtime_path = PathBuf::from(gwt_core::env::var_os(
        gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
    )?);
    let child = SessionRuntimeState::load(&runtime_path).ok()?.child_pid?;
    let chain = crate::process::command_lines_below(std::process::id(), child)?;
    let agent = nested_agent_in(&chain)?;
    // Only the session's own CLI carries the conversation gwt recorded for it.
    if gwt_agent::validate_session_id_path_component(session_id.as_str()).is_ok() {
        let recorded = gwt_agent::sessions_dir_from_runtime_path(&runtime_path)
            .map(|sessions| sessions.join(format!("{}.toml", session_id.as_str())))
            .and_then(|path| gwt_agent::Session::load(&path).ok());
        let sent = RawHookEvent::read_from_str(input)
            .ok()
            .flatten()
            .and_then(|event| event.session_id());
        if let (Some(recorded), Some(sent)) = (
            recorded
                .as_ref()
                .and_then(gwt_agent::Session::exact_resume_session_id),
            sent.as_ref(),
        ) {
            if recorded == sent.as_str() {
                return None;
            }
        }
    }
    Some(agent)
}

/// `chain` holds the command line of every process from the session's child
/// down to this hook. Neighbouring processes of one CLI are its launcher and
/// its body, so they count as one.
fn nested_agent_in(chain: &[Vec<String>]) -> Option<&'static str> {
    let mut previous = None;
    let mut outer = None;
    for argv in chain {
        let agent = agent_of(argv);
        if let Some(agent) = agent {
            if outer.is_some() && previous != Some(agent) {
                return Some(agent);
            }
            outer = Some(agent);
        }
        previous = agent;
    }
    None
}

fn agent_of(argv: &[String]) -> Option<&'static str> {
    let program = argv.first()?;
    if let Some(agent) = agent_named(stem(program)) {
        return Some(agent);
    }
    if !matches!(
        stem(program).trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'),
        "node" | "bun" | "deno" | "python" | "sh" | "bash" | "zsh" | "dash"
    ) {
        return None;
    }
    let script = argv[1..].iter().find(|arg| !arg.starts_with('-'))?;
    agent_named(stem(script)).or_else(|| {
        let script = script.replace('\\', "/");
        gwt_agent::builtin_agent_descriptors()
            .iter()
            .find(|descriptor| {
                descriptor
                    .distribution
                    .npm_package()
                    .is_some_and(|package| script.contains(&format!("node_modules/{package}/")))
            })
            .map(|descriptor| descriptor.command)
    })
}

fn agent_named(name: &str) -> Option<&'static str> {
    gwt_agent::builtin_agent_descriptors()
        .iter()
        .map(|descriptor| descriptor.command)
        .find(|command| command.eq_ignore_ascii_case(name))
}

fn stem(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, extension))
            if ["exe", "cmd", "js", "mjs", "cjs", "py"]
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension)) =>
        {
            stem
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(chain: &[&[&str]]) -> Option<&'static str> {
        let chain: Vec<Vec<String>> = chain
            .iter()
            .map(|argv| argv.iter().map(|arg| arg.to_string()).collect())
            .collect();
        nested_agent_in(&chain)
    }

    const HOOK: &[&str] = &["/bin/sh", "-c", "gwtd hook event Stop"];

    #[test]
    fn the_sessions_own_cli_is_not_nested() {
        for chain in [
            vec![&["claude"][..], HOOK],
            vec![&["/bin/zsh", "-l"][..], &["claude", "--resume", "x"], HOOK],
            vec![
                &["npm exec @anthropic-ai/claude-code@latest"][..],
                &["sh", "-c", "claude --model opus"],
                &["node", "/x/node_modules/@anthropic-ai/claude-code/cli.js"],
                HOOK,
            ],
            vec![
                &["bunx", "@openai/codex@latest"][..],
                &["node", "/x/node_modules/@openai/codex/bin/codex.js"],
                &["/x/node_modules/@openai/codex/vendor/codex", "--yolo"],
                HOOK,
            ],
            vec![&["bash", "/home/u/bin/claude"][..], &["claude"], HOOK],
            vec![&["python3.12", "/opt/hermes/bin/hermes"][..], HOOK],
            vec![&["my-agent"][..], HOOK],
        ] {
            assert_eq!(nested(&chain), None, "{chain:?}");
        }
    }

    #[test]
    fn a_cli_started_from_the_sessions_cli_is_nested() {
        for (chain, agent) in [
            (
                vec![
                    &["claude"][..],
                    &["/bin/bash", "-c", "codex exec review"],
                    &["node", "/x/node_modules/@openai/codex/bin/codex.js", "exec"],
                    &["/x/codex", "exec"],
                    HOOK,
                ],
                "codex",
            ),
            (
                vec![
                    &["C:\\bin\\codex.exe"][..],
                    &["pwsh.exe", "-Command", "claude -p hi"],
                    &["C:\\bin\\claude.exe", "-p", "hi"],
                    HOOK,
                ],
                "claude",
            ),
            (
                vec![
                    &["claude"][..],
                    &["/bin/zsh", "-c", "claude -p hi"],
                    &["claude", "-p", "hi"],
                    HOOK,
                ],
                "claude",
            ),
            (
                vec![&["claude"][..], &["codex", "mcp-server"], HOOK],
                "codex",
            ),
        ] {
            assert_eq!(nested(&chain), Some(agent), "{chain:?}");
        }
    }
}
