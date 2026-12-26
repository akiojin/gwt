//! The work of a conversation that gets full goes on in a new one (the
//! agent-seat-and-conversation specification, FR-005 to FR-007).
//!
//! The hooks of the agent itself look at how full its conversation is: that
//! works with no window open, and the end of a turn is where a piece of work
//! ends. First the agent writes down what the next conversation has to know.
//! Later it is asked to save its work, the same way as before a stop, and the
//! task goes back to the front of the queue.

use std::{io, path::Path, path::PathBuf, time::Duration};

use gwt_agent::{AgentId, Session};
use gwt_core::usage::context_room::{claude_used_pct, codex_used_pct, ClaudeWindow};
use serde::{Deserialize, Serialize};

use crate::scheduler::{AgentSwitchStop, SchedulerPrefs};

/// How often a turn at work is looked at. Its end and its start always are.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// What is known about the room of one conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Room {
    /// `None` when it cannot be told; then nothing is done about it.
    used_pct: Option<u8>,
    #[serde(default)]
    asked_for_notes: bool,
    /// The request to save that the agent was told about during its turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told_operation: Option<String>,
}

fn room_path(session_id: &str) -> io::Result<PathBuf> {
    gwt_agent::validate_session_id_path_component(session_id).map_err(io::Error::other)?;
    Ok(gwt_core::paths::gwt_sessions_dir()
        .join("handovers")
        .join(format!("{session_id}.room.json")))
}

fn read_room(path: &Path) -> Room {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_room(path: &Path, room: &Room) -> io::Result<()> {
    std::fs::create_dir_all(path.parent().expect("the handover folder"))?;
    gwt_core::atomic_file::write_atomic(path, &serde_json::to_vec(room)?)
}

fn project_prefs(session: &Session) -> io::Result<(PathBuf, SchedulerPrefs)> {
    let root = session
        .project_state_root
        .clone()
        .unwrap_or_else(|| session.worktree_path.clone());
    let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root))?;
    Ok((root, prefs))
}

fn load_session(session_id: &str) -> io::Result<Session> {
    gwt_agent::validate_session_id_path_component(session_id).map_err(io::Error::other)?;
    Session::load(&gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")))
}

fn used_pct(session: &Session, input: &str) -> Option<u8> {
    let input: serde_json::Value = serde_json::from_str(input).ok()?;
    let transcript = input["transcript_path"]
        .as_str()
        .or_else(|| input["transcriptPath"].as_str())
        .filter(|path| !path.is_empty())
        .map(Path::new)?;
    match session.agent_id {
        AgentId::ClaudeCode => claude_used_pct(
            transcript,
            session.model.as_deref(),
            &ClaudeWindow {
                auto_compact: gwt_core::env::var("CLAUDE_CODE_AUTO_COMPACT_WINDOW").ok(),
                percent: gwt_core::env::var("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE").ok(),
                without_1m: gwt_core::env::var("CLAUDE_CODE_DISABLE_1M_CONTEXT")
                    .is_ok_and(|value| value.trim() == "1"),
            },
        ),
        AgentId::Codex => codex_used_pct(transcript),
        // The others do not say what they hold.
        _ => None,
    }
}

impl Room {
    /// Whether its agent is asked for its notes now: once, and again after the
    /// conversation was shortened.
    fn asks_for_notes(&mut self, notes_pct: u8) -> bool {
        match self.used_pct {
            Some(used) if used >= notes_pct => !std::mem::replace(&mut self.asked_for_notes, true),
            Some(_) => {
                self.asked_for_notes = false;
                false
            }
            None => false,
        }
    }
}

/// Look at the conversation of `session_id` at a hook, and return what its agent
/// is told with it.
pub(crate) fn look(event: &str, input: &str, session_id: Option<&str>) -> Option<String> {
    let session_id = session_id.map(str::trim).filter(|id| !id.is_empty())?;
    look_at(event, input, session_id).unwrap_or_else(|error| {
        tracing::warn!(%error, "the room of a conversation could not be checked");
        None
    })
}

fn look_at(event: &str, input: &str, session_id: &str) -> io::Result<Option<String>> {
    let path = room_path(session_id)?;
    let lately = std::fs::metadata(&path)
        .and_then(|file| file.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|since| since < LOOK_EVERY));
    if event == "PreToolUse" && lately {
        return Ok(None);
    }
    let session = load_session(session_id)?;
    let mut room = read_room(&path);
    let text = match session.linked_issue_number {
        // A person talks with it, or it is the Project Manager.
        None => None,
        Some(_) => what_to_tell(event, input, &session, &mut room)?,
    };
    // Written all the same: a turn at work is not looked at again for a while.
    write_room(&path, &room)?;
    Ok(text)
}

fn what_to_tell(
    event: &str,
    input: &str,
    session: &Session,
    room: &mut Room,
) -> io::Result<Option<String>> {
    let (root, mut prefs) = project_prefs(session)?;
    let tuning = prefs.autonomous_tuning.clone();
    room.used_pct = used_pct(session, input);
    let renewable = prefs.renewable_issue(&session.id);
    if let (Some(issue_number), Some(used)) = (renewable, room.used_pct) {
        if used >= tuning.conversation_renewal_pct {
            let asked = crate::scheduler::request_save_before_stop(
                &root,
                &gwt_core::paths::gwt_sessions_dir(),
                issue_number,
                AgentSwitchStop::for_a_full_conversation(),
            );
            match asked {
                Ok(_) => prefs = project_prefs(session)?.1,
                // A seat that cannot be asked now is asked at the next look.
                Err(error) => {
                    tracing::info!(issue_number, %error, "a full conversation was not asked to save");
                }
            }
        }
    }
    // Nothing can be told to an agent whose turn ends.
    if event == "Stop" {
        return Ok(None);
    }
    if let Some(waiting) = prefs.save_request_waiting_for(&session.id) {
        let operation = &waiting.request.operation_id;
        if room.told_operation.as_ref() == Some(operation) {
            return Ok(None);
        }
        room.told_operation = Some(operation.clone());
        let renews = waiting.stop.as_ref().is_some_and(|stop| stop.renews);
        return Ok(Some(end_the_turn(room.used_pct.filter(|_| renews))));
    }
    Ok(match room.used_pct.filter(|_| renewable.is_some()) {
        Some(used) if room.asks_for_notes(tuning.conversation_notes_pct) => {
            Some(crate::conversation_move::ask_a_full_conversation(
                used,
                tuning.conversation_renewal_pct,
            ))
        }
        _ => None,
    })
}

/// What an agent at work is told once it was asked to save, for a conversation
/// that has used `renews_at` percent of its room or before a stop.
fn end_the_turn(renews_at: Option<u8>) -> String {
    let (title, why, then) = match renews_at {
        Some(used) => (
            "This conversation is nearly full",
            format!("It has used {used}% of its room, so gwt goes on with this Issue in a new conversation."),
            " and starts the next conversation with what you saved",
        ),
        None => (
            "This seat ends after your next save",
            "This Issue was asked to stop once its work is saved.".to_string(),
            "",
        ),
    };
    format!(
        "# {title}\n\n\
         {why} Finish the piece of work you are on, begin no other, and end your turn; the Issue \
         itself stays open. gwt then asks you to save the work{then}."
    )
}

/// Whether `session_id` was asked to save its work and end, and is told how as
/// soon as its turn ends.
pub(crate) fn save_request_waits(session_id: &str) -> bool {
    load_session(session_id.trim())
        .and_then(|session| project_prefs(&session))
        .is_ok_and(|(_, prefs)| prefs.save_request_waiting_for(session_id.trim()).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// agent-seat-and-conversation FR-035: once, and again after the conversation
    /// was shortened.
    #[test]
    fn a_conversation_is_asked_for_its_notes_once() {
        let mut room = Room::default();
        let mut at = |used: Option<u8>| {
            room.used_pct = used;
            room.asks_for_notes(70)
        };
        assert!(!at(None));
        assert!(!at(Some(69)));
        assert!(at(Some(70)));
        assert!(!at(None), "what cannot be told changes nothing");
        assert!(!at(Some(84)));
        assert!(!at(Some(20)));
        assert!(at(Some(71)));
        let mut full = Room {
            used_pct: Some(100),
            ..Room::default()
        };
        assert!(!full.asks_for_notes(101), "switched off");
    }

    #[test]
    fn a_turn_at_work_is_looked_at_now_and_then() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _window =
            gwt_core::test_support::ScopedEnvVar::unset("CLAUDE_CODE_AUTO_COMPACT_WINDOW");
        let _percent =
            gwt_core::test_support::ScopedEnvVar::unset("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE");
        let _native = gwt_core::test_support::ScopedEnvVar::unset("CLAUDE_CODE_DISABLE_1M_CONTEXT");
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let mut session = Session::new(worktree.path(), "work/issue-41", AgentId::ClaudeCode);
        session.linked_issue_number = Some(41);
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let transcript = worktree.path().join("conversation.jsonl");
        let holds = |tokens: u64| {
            let answer = serde_json::json!({ "type": "assistant", "message": {
                "model": "claude-opus-5-6",
                "usage": { "input_tokens": tokens, "output_tokens": 1 },
            }});
            std::fs::write(&transcript, answer.to_string()).unwrap();
        };
        let input = serde_json::json!({ "transcript_path": transcript }).to_string();
        let path = room_path(&session.id).unwrap();
        let known = || read_room(&path).used_pct;

        holds(36_700);
        assert!(look("PreToolUse", &input, Some(&session.id)).is_none());
        assert_eq!(known(), Some(10));
        holds(330_300);
        look("PreToolUse", &input, Some(&session.id));
        assert_eq!(known(), Some(10), "a moment later nothing is read again");
        // No seat of the queue runs it, so a person decides about it.
        assert!(look("UserPromptSubmit", &input, Some(&session.id)).is_none());
        assert_eq!(known(), Some(90));
        assert!(!save_request_waits(&session.id));
        assert!(look("Stop", "{}", Some(&session.id)).is_none());
        assert_eq!(known(), None, "without a transcript it cannot be told");

        // A person asked to stop it after its next save.
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(worktree.path());
        let intents = serde_json::from_value(serde_json::json!({ "operation": {
            "request": {"operation_id": "operation", "member_id": "member",
                "expected_roster_revision": 1, "disposition": "save_and_return"},
            "source": {"assignment": {"role": "implementation", "reservation_id": "reservation",
                    "session_id": session.id, "issue_number": 41, "spec_number": null,
                    "delivery_id": "delivery", "host_id": "host", "host_pid": 1, "host_started_at": 2},
                "window_id": "window", "claim_id": "claim",
                "confirmation": {"window_id": "window", "claim_id": "claim",
                    "delivery_id": "delivery", "confirmed_at": "2026-12-26T00:00:00Z"}},
            "stage": "requested",
            "stop": {"reason": "enough for today", "by": "person"}
        }}))
        .unwrap();
        let prefs = SchedulerPrefs {
            agent_switch_intents: intents,
            ..SchedulerPrefs::default()
        };
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(save_request_waits(&session.id), "its turn may end now");
        let told = look("UserPromptSubmit", &input, Some(&session.id)).unwrap();
        assert!(
            told.contains("asked to stop once its work is saved"),
            "{told}"
        );
        assert!(look("UserPromptSubmit", &input, Some(&session.id)).is_none());
        assert!(end_the_turn(Some(90)).contains("used 90% of its room"));

        assert!(look("Stop", &input, Some("../elsewhere")).is_none());
        assert!(look("Stop", &input, None).is_none());
    }
}
