//! Sign-ins that a tool's maker refused though this computer still has them
//! (scheduler specification FR-103).
//!
//! An expired sign-in looks like a good one until an agent asks its maker. The
//! runtime that saw the refusal writes it here for the credential home the
//! agent ran on, so that no other agent starts on it, in any project. The
//! refusal is over when the sign-in is written again: by the person, by gwt's
//! Accounts screen, or by the tool itself.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gwt_agent::AgentId;
use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

/// The refused sign-in an agent stopped on.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LostSignIn {
    pub tool: String,
    /// The credential home of the agent.
    pub home: PathBuf,
    /// RFC3339 time at which gwt first saw the refusal on the agent's screen.
    pub since: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Loss {
    #[serde(flatten)]
    sign_in: LostSignIn,
    /// A person said that they signed in again, by putting a task back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    given_back_at: Option<String>,
}

impl Loss {
    fn is_of(&self, tool: &str, home: &Path) -> bool {
        self.sign_in.tool == tool && self.sign_in.home == home
    }
}

/// One file per host: a sign-in is the host's, not any project's.
fn path() -> PathBuf {
    gwt_core::paths::gwt_home()
        .join("usage")
        .join("lost-sign-ins.json")
}

fn read() -> Vec<Loss> {
    fs::read(path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn change(change: impl FnOnce(&mut Vec<Loss>) -> bool) -> io::Result<()> {
    let path = path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    gwt_core::operation_deadline::lock_exclusive(&lock)?;
    let mut losses = read();
    if !change(&mut losses) {
        return Ok(());
    }
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec(&losses)?)
}

fn known_tool(tool: &str) -> Option<&'static str> {
    match gwt_agent::resolve_agent_id(tool)? {
        AgentId::ClaudeCode => Some("claude"),
        AgentId::Codex => Some("codex"),
        AgentId::GrokBuild => Some("grok"),
        _ => None,
    }
}

/// When the sign-in at `home` was last written, where this computer tells it.
fn written_at(tool: &str, home: &Path) -> Option<UtcTimestamp> {
    match tool {
        "claude" => {
            let file_counts = crate::account_homes::claude_file_says(home) != Some(false);
            claude_written_at(home, file_counts)
        }
        "codex" => {
            let probe = crate::scheduler::ProviderAuthProbe {
                codex_home: Some(home),
                ..Default::default()
            };
            (crate::scheduler::provider_auth_state("codex", &probe)
                == crate::scheduler::ProviderAuthState::Authenticated)
                .then(|| gwt_core::usage::codex::auth_modified_at(home))
                .flatten()
        }
        // Grok keeps its sign-in in a file of the same name.
        "grok" => gwt_core::usage::codex::auth_modified_at(home),
        _ => None,
    }
}

fn claude_written_at(home: &Path, file_counts: bool) -> Option<UtcTimestamp> {
    let usual = gwt_core::paths::home_dir().map(|user| user.join(".claude"));
    let own = (usual.as_deref() != Some(home)).then_some(home);
    gwt_core::usage::claude::sign_in_written_at(home, own, file_counts)
}

/// The credential home `session` runs on, or `None` when what its maker says
/// about the sign-in is not about one of this computer.
pub fn home_of(session: &gwt_agent::Session) -> Option<(&'static str, PathBuf)> {
    let tool = known_tool(session.agent_id.command())?;
    if session.runtime_target != gwt_agent::LaunchRuntimeTarget::Host
        || session.backend_id.is_some()
    {
        return None;
    }
    let account = session.execution_account.as_ref();
    if account.is_some_and(|account| account.is_model_server()) {
        return None;
    }
    let home = match (
        account.and_then(|account| account.credential_home.as_deref()),
        &session.codex_auth_root,
    ) {
        (Some(home), _) => PathBuf::from(home),
        (None, Some(root)) if tool == "codex" => root.path.clone(),
        (None, _) if account.is_some() => crate::account_homes::usual_home(tool)?,
        (None, _) => own_home(tool)?,
    };
    Some((tool, home))
}

fn own_home(tool: &str) -> Option<PathBuf> {
    match tool {
        "claude" => gwt_core::usage::claude::claude_home(),
        "codex" => gwt_core::usage::codex::codex_home(),
        "grok" => gwt_core::usage::grok::grok_home(),
        _ => None,
    }
}

/// Keep the refusal, first seen at `since`, that an agent started at
/// `started_at` got. An agent that is older than the sign-in may still hold the
/// one before it, so its refusal says nothing about the one that new agents
/// would use.
pub fn record(lost: &LostSignIn, started_at: UtcTimestamp) {
    if written_at(&lost.tool, &lost.home).is_none_or(|written| written > started_at) {
        return;
    }
    let result = change(|losses| {
        if let Some(known) = losses
            .iter_mut()
            .find(|loss| loss.is_of(&lost.tool, &lost.home))
        {
            if stands(known) {
                return false;
            }
            known.sign_in = lost.clone();
            known.given_back_at = None;
        } else {
            losses.push(Loss {
                sign_in: lost.clone(),
                given_back_at: None,
            });
        }
        true
    });
    if let Err(error) = result {
        tracing::warn!(%error, tool = %lost.tool, "the refused sign-in could not be recorded");
    }
}

fn stands(loss: &Loss) -> bool {
    loss.given_back_at.is_none()
        && written_at(&loss.sign_in.tool, &loss.sign_in.home)
            .zip(UtcTimestamp::parse_rfc3339(&loss.sign_in.since))
            .is_some_and(|(written, since)| written <= since)
}

/// Whether the sign-in of `tool` at `home` (`None` is the tool's own) was
/// refused, and has not been written again since.
pub fn is_lost(tool: &str, home: Option<&Path>) -> bool {
    let Some(tool) = known_tool(tool) else {
        return false;
    };
    let Some(home) = home.map(Path::to_path_buf).or_else(|| own_home(tool)) else {
        return false;
    };
    let losses = read();
    let Some(loss) = losses.iter().find(|loss| loss.is_of(tool, &home)) else {
        return false;
    };
    let lost = stands(loss);
    if !lost && loss.given_back_at.is_none() && is_back(&loss.sign_in) {
        // It is over for good. Asking when a sign-in was written can take a
        // while on macOS, so nobody asks for this one again.
        let over = loss.clone();
        let _ = change(|losses| {
            let before = losses.len();
            losses.retain(|loss| *loss != over);
            losses.len() != before
        });
    }
    lost
}

/// Whether the sign-in an agent stopped on is there again.
pub fn is_back(lost: &LostSignIn) -> bool {
    let Some(since) = UtcTimestamp::parse_rfc3339(&lost.since) else {
        return false;
    };
    let later = |time: Option<UtcTimestamp>| time.is_some_and(|time| time > since);
    // Claude Code also writes its file when it drops a sign-in, so one answer
    // about the file decides, and while there is none nothing is back.
    let written = match lost.tool.as_str() {
        "claude" => crate::account_homes::claude_file_settled(&lost.home)
            .and_then(|file_counts| claude_written_at(&lost.home, file_counts)),
        tool => written_at(tool, &lost.home),
    };
    later(written)
        || read()
            .iter()
            .filter(|loss| loss.is_of(&lost.tool, &lost.home))
            .filter_map(|loss| loss.given_back_at.as_deref())
            .any(|at| later(UtcTimestamp::parse_rfc3339(at)))
}

/// The person put a task back that waited for this sign-in, which says that it
/// is there again. Agents that find out otherwise report it anew.
pub fn give_back(lost: &LostSignIn, now: &str) {
    let result = change(|losses| {
        match losses
            .iter_mut()
            .find(|loss| loss.is_of(&lost.tool, &lost.home))
        {
            Some(loss) => loss.given_back_at = Some(now.to_owned()),
            None => losses.push(Loss {
                sign_in: lost.clone(),
                given_back_at: Some(now.to_owned()),
            }),
        }
        true
    });
    if let Err(error) = result {
        tracing::warn!(%error, tool = %lost.tool, "the sign-in could not be recorded as back");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    fn at(time: &str) -> UtcTimestamp {
        UtcTimestamp::parse_rfc3339(time).unwrap()
    }

    fn write_sign_in(home: &Path, time: &str) {
        fs::create_dir_all(home).unwrap();
        let file = home.join("auth.json");
        fs::write(&file, r#"{"tokens":{"access_token":"a"}}"#).unwrap();
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(at(time).into())
            .unwrap();
    }

    fn lost(home: &Path, since: &str) -> LostSignIn {
        LostSignIn {
            tool: "codex".into(),
            home: home.into(),
            since: since.into(),
        }
    }

    #[test]
    fn a_refused_sign_in_stays_lost_until_it_is_written_again() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("gwt"));
        let home = temp.path().join("codex");
        let _codex = ScopedEnvOverride::set("CODEX_HOME", &home);
        write_sign_in(&home, "2026-12-27T00:00:00Z");
        let refused = lost(&home, "2026-12-27T02:00:00Z");
        assert!(!is_lost("codex", None));

        record(&refused, at("2026-12-26T23:00:00Z"));
        assert!(
            !is_lost("codex", None),
            "an agent older than the sign-in may still use the one before it"
        );
        record(&refused, at("2026-12-27T01:00:00Z"));
        assert!(is_lost("codex", None) && is_lost("codex", Some(&home)));
        assert!(!is_back(&refused));
        assert!(!is_lost("codex", Some(&temp.path().join("other"))));
        assert!(!is_lost("claude", None));

        write_sign_in(&home, "2026-12-27T03:00:00Z");
        assert!(!is_lost("codex", None));
        assert!(is_back(&refused));

        // The next one that is refused is a loss of its own.
        let again = lost(&home, "2026-12-27T05:00:00Z");
        record(&again, at("2026-12-27T04:00:00Z"));
        assert!(is_lost("codex", None));
        assert!(!is_back(&again));
    }

    #[test]
    fn a_task_put_back_counts_as_signed_in_until_it_is_refused_again() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("gwt"));
        let home = temp.path().join("codex");
        write_sign_in(&home, "2026-12-27T00:00:00Z");
        let refused = lost(&home, "2026-12-27T02:00:00Z");
        let started = at("2026-12-27T01:00:00Z");
        record(&refused, started);
        give_back(&refused, "2026-12-27T03:00:00Z");
        assert!(!is_lost("codex", Some(&home)));
        assert!(is_back(&refused));
        let again = lost(&home, "2026-12-27T03:01:00Z");
        record(&again, started);
        assert!(is_lost("codex", Some(&home)));
        assert!(!is_back(&again));
    }

    #[test]
    fn a_refused_sign_in_of_grok_build_is_lost_too() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("gwt"));
        let home = temp.path().join("grok");
        write_sign_in(&home, "2026-12-27T00:00:00Z");
        let refused = LostSignIn {
            tool: "grok".into(),
            ..lost(&home, "2026-12-27T02:00:00Z")
        };
        record(&refused, at("2026-12-27T01:00:00Z"));
        assert!(is_lost("grok", Some(&home)));
        write_sign_in(&home, "2026-12-27T03:00:00Z");
        assert!(!is_lost("grok", Some(&home)), "signed in again");
    }

    #[test]
    fn a_file_claude_code_wrote_is_a_sign_in_again_only_when_it_says_so() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("gwt"));
        let home = temp.path().join("claude-2");
        fs::create_dir_all(&home).unwrap();
        let write = |time: &str| {
            let file = home.join(".credentials.json");
            fs::write(&file, "never opened").unwrap();
            let file = fs::File::options().write(true).open(file).unwrap();
            file.set_modified(at(time).into()).unwrap();
        };
        let refused = LostSignIn {
            tool: "claude".into(),
            ..lost(&home, "2026-12-27T02:00:00Z")
        };
        write("2026-12-27T00:00:00Z");
        record(&refused, at("2026-12-27T01:00:00Z"));
        // A gwt that just started did not ask yet, and still knows the loss.
        assert!(is_lost("claude", Some(&home)));

        write("2026-12-27T03:00:00Z");
        assert!(!is_back(&refused), "nobody said yet what was written");
        crate::account_homes::claude_said(&home, r#"{"loggedIn":false}"#);
        assert!(!is_back(&refused), "it dropped the sign-in");
        write("2026-12-27T04:00:00Z");
        let signed_in = r#"{"loggedIn":true,"authMethod":"claude.ai"}"#;
        crate::account_homes::claude_said(&home, signed_in);
        assert!(is_back(&refused));
        assert!(!is_lost("claude", Some(&home)));

        // One that gives no answer does not keep the work waiting for ever.
        let later = LostSignIn {
            since: "2026-12-27T05:00:00Z".into(),
            ..refused
        };
        write("2026-12-27T06:00:00Z");
        assert!(!is_back(&later), "not asked yet");
        crate::account_homes::claude_said_nothing(&home);
        assert!(is_back(&later));
        fs::write(home.join(".claude.json"), "{}").unwrap();
        assert!(!is_back(&later), "the files show no account");
    }

    #[test]
    fn a_sign_in_whose_date_is_unknown_holds_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("gwt"));
        let home = temp.path().join("codex");
        let refused = lost(&home, "2026-12-27T02:00:00Z");
        record(&refused, at("2026-12-27T01:00:00Z"));
        assert!(!is_lost("codex", Some(&home)));
        assert!(!is_back(&refused), "nobody signed in again");
        give_back(&refused, "2026-12-27T03:00:00Z");
        assert!(is_back(&refused));
    }
}
