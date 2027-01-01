//! What an agent at work is told when its seat was asked to save its work and
//! end (the agent-seat-and-conversation specification, FR-037).
//!
//! The text that asks for the save reaches only an agent whose turn has ended.
//! So the hooks of the agent itself tell it once, and its turn may end.

use std::{io, path::PathBuf, time::Duration};

use gwt_agent::Session;
use serde::{Deserialize, Serialize};

use crate::scheduler::SchedulerPrefs;

/// How often a turn at work is looked at. Its start always is.
const LOOK_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Default, Serialize, Deserialize)]
struct Told {
    /// The request to save that the agent was told about during its turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told_operation: Option<String>,
}

fn told_path(session_id: &str) -> io::Result<PathBuf> {
    gwt_agent::validate_session_id_path_component(session_id).map_err(io::Error::other)?;
    Ok(gwt_core::paths::gwt_sessions_dir()
        .join("handovers")
        .join(format!("{session_id}.save.json")))
}

fn project_prefs(session: &Session) -> io::Result<SchedulerPrefs> {
    let root = session
        .project_state_root
        .as_ref()
        .unwrap_or(&session.worktree_path);
    crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
}

fn load_session(session_id: &str) -> io::Result<Session> {
    gwt_agent::validate_session_id_path_component(session_id).map_err(io::Error::other)?;
    Session::load(&gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")))
}

/// Return what the agent of `session_id` is told with this hook.
pub(crate) fn look(event: &str, session_id: Option<&str>) -> Option<String> {
    let session_id = session_id.map(str::trim).filter(|id| !id.is_empty())?;
    look_at(event, session_id).unwrap_or_else(|error| {
        tracing::warn!(%error, "whether a seat has to save could not be checked");
        None
    })
}

fn look_at(event: &str, session_id: &str) -> io::Result<Option<String>> {
    let path = told_path(session_id)?;
    let lately = std::fs::metadata(&path)
        .and_then(|file| file.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|since| since < LOOK_EVERY));
    if event == "PreToolUse" && lately {
        return Ok(None);
    }
    let session = load_session(session_id)?;
    let mut told: Told = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    // Without an Issue a person talks with it, or it is the Project Manager.
    let waiting = match session.linked_issue_number {
        Some(_) => project_prefs(&session)?
            .save_request_waiting_for(&session.id)
            .map(|waiting| waiting.request.operation_id.clone()),
        None => None,
    };
    let text = (waiting.is_some() && waiting != told.told_operation).then(|| {
        told.told_operation = waiting;
        END_THE_TURN.to_owned()
    });
    // Written all the same: a turn at work is not looked at again for a while.
    std::fs::create_dir_all(path.parent().expect("the handover folder"))?;
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec(&told)?)?;
    Ok(text)
}

const END_THE_TURN: &str = "# This seat ends after your next save\n\n\
     This Issue was asked to stop once its work is saved. Finish the piece of work you are on, \
     begin no other, and end your turn; the Issue itself stays open. gwt then asks you to save \
     the work.";

/// Whether `session_id` was asked to save its work and end, and is told how as
/// soon as its turn ends.
pub(crate) fn save_request_waits(session_id: &str) -> bool {
    load_session(session_id.trim())
        .and_then(|session| project_prefs(&session))
        .is_ok_and(|prefs| prefs.save_request_waiting_for(session_id.trim()).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_agent::AgentId;

    /// agent-seat-and-conversation FR-037, FR-045 and AC-023: only a request to
    /// stop ends the turn. The percentages that an earlier gwt saved end none.
    #[test]
    fn an_agent_is_told_once_to_end_its_turn_and_only_when_someone_asked() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let mut session = Session::new(worktree.path(), "work/issue-41", AgentId::ClaudeCode);
        session.linked_issue_number = Some(41);
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let id = Some(session.id.as_str());
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(worktree.path());

        let mut saved = serde_json::to_value(SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            ..SchedulerPrefs::default()
        })
        .unwrap();
        saved["autonomous_tuning"]["conversation_notes_pct"] = 70.into();
        saved["autonomous_tuning"]["conversation_renewal_pct"] = 85.into();
        std::fs::create_dir_all(prefs_path.parent().unwrap()).unwrap();
        std::fs::write(&prefs_path, saved.to_string()).unwrap();
        assert_eq!(look("UserPromptSubmit", id), None);
        assert!(!save_request_waits(&session.id));
        let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(prefs.enabled, "the older settings are read");
        assert!(prefs.agent_switch_intents.is_empty(), "nobody is asked");

        // A person asked to stop it after its next save.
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
            ..prefs
        };
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(save_request_waits(&session.id), "its turn may end now");
        assert_eq!(look("PreToolUse", id), None, "looked at a moment ago");
        let told = look("UserPromptSubmit", id).unwrap();
        assert!(
            told.contains("asked to stop once its work is saved"),
            "{told}"
        );
        assert_eq!(look("UserPromptSubmit", id), None);
        assert_eq!(look("UserPromptSubmit", Some("../elsewhere")), None);
        assert_eq!(look("UserPromptSubmit", None), None);
    }
}
