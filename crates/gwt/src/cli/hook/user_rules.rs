//! The user's rules, told to the PM and to every agent (managed hooks, pm-agent
//! FR-3431-R9). They come with the start of a session and with every prompt. A
//! rule that changes under running work comes with the next tool call, once.

use std::{io, path::Path, path::PathBuf};

use gwt_core::user_rule;

/// Which list the session was shown last, as a digest.
fn told_path(session_id: &str) -> io::Result<PathBuf> {
    gwt_agent::validate_session_id_path_component(session_id).map_err(io::Error::other)?;
    Ok(gwt_core::paths::gwt_sessions_dir()
        .join("handovers")
        .join(format!("{session_id}.rules")))
}

/// What `event` tells about the rules. Only call it where the text is shown: it
/// counts as told.
pub(super) fn context(event: &str, worktree: &Path, session: Option<&str>) -> Option<String> {
    let rules = user_rule::context(worktree).unwrap_or_else(|error| {
        tracing::warn!(%error, "the user's rules could not be read");
        Some(user_rule::RULES_UNAVAILABLE.into())
    });
    let every_time = matches!(event, "SessionStart" | "UserPromptSubmit");
    let told = session
        .map(str::trim)
        .filter(|session| !session.is_empty())
        .and_then(|session| told_path(session).ok());
    let Some(path) = told else {
        return rules.filter(|_| every_time);
    };
    let digest = rules.as_ref().map_or_else(String::new, |rules| {
        gwt_core::pm_authorization::digest(rules.as_bytes())
    });
    // Whoever never heard of a rule is as told as one without any.
    let changed = std::fs::read_to_string(&path).unwrap_or_default() != digest;
    if changed {
        let kept = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, &digest));
        if let Err(error) = kept {
            tracing::warn!(%error, "which rules a session knows could not be kept");
            // Without it every tool call would tell them again.
            if !every_time {
                return None;
            }
        }
    }
    match rules {
        Some(rules) if every_time => Some(rules),
        Some(rules) => changed.then(|| {
            format!("The user changed the rules just now. They hold from this step on.\n\n{rules}")
        }),
        None => changed.then(|| user_rule::RULES_ENDED.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::{
        test_support::ScopedGwtHome,
        user_instruction,
        user_rule::{Rule, RuleKind},
    };

    /// AC-R9-3: every session hears the rules at its start and with each
    /// prompt, and of a change at once, with its next tool call.
    #[test]
    fn a_session_is_told_the_rules_and_each_change_once() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let say = |event: &str| context(event, &repo, Some("agent-a"));
        for event in ["SessionStart", "UserPromptSubmit", "PreToolUse"] {
            assert_eq!(say(event), None);
        }
        let path = user_instruction::instructions_path(&repo);
        let set = |text: &str| {
            let rule = Rule::new(RuleKind::Never, text, &[]).unwrap();
            user_rule::set_in_settings(&path, &rule, None).unwrap();
        };
        set("Force push");
        let told = say("PreToolUse").unwrap();
        assert!(told.starts_with("The user changed the rules just now."));
        assert!(told.contains("- Force push ("));
        assert_eq!(say("PreToolUse"), None);
        for event in ["SessionStart", "UserPromptSubmit"] {
            assert!(say(event).unwrap().starts_with("# The user's rules"));
        }
        set("Delete data");
        assert!(say("UserPromptSubmit").unwrap().contains("Delete data"));
        assert_eq!(say("PreToolUse"), None, "told with the prompt");

        for entry in user_instruction::load(&repo).unwrap() {
            user_instruction::withdraw_standing(&path, &entry.id).unwrap();
        }
        assert!(say("PreToolUse")
            .unwrap()
            .starts_with("The user ended their rules."));

        assert_eq!(say("UserPromptSubmit"), None);

        std::fs::write(&path, b"broken").unwrap();
        assert!(say("UserPromptSubmit")
            .unwrap()
            .contains("could not be read"));
        assert!(context("SessionStart", &repo, None).is_some());
    }
}
