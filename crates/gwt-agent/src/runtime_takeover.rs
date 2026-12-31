//! Moves a Session's runtime sidecar to the process that took its agent over
//! (Issue #9051).
//!
//! Sidecars live in a namespace named after the owning process, and an agent
//! carries the path of the one it was started with in its environment. When a
//! restarted daemon takes a running agent over, the sidecar moves to the new
//! namespace and a redirect tells the agent's later commands where it went.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    session::{runtime_publication_lease, runtime_state_path_for_pid, runtime_writer_lease},
    with_session_path_lease, SessionPathState, SessionRuntimeState,
};

/// Where the sidecar of one Session went. `from` is the namespace in the
/// agent's environment, which never changes while the agent runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Redirect {
    from: u32,
    to: u32,
}

fn redirect_path(sessions_dir: &Path, session_id: &str) -> PathBuf {
    sessions_dir
        .join("runtime-moved")
        .join(format!("{session_id}.json"))
}

fn load_redirect(sessions_dir: &Path, session_id: &str) -> Option<Redirect> {
    let bytes = fs::read(redirect_path(sessions_dir, session_id)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The exact running child that a sidecar must describe to be moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakenOverChild {
    pub pid: u32,
    pub started_at: u64,
    pub incarnation: u64,
}

/// Move the sidecar of `session_id` to `host_pid`. `launched_by` is the
/// process that started the agent. Refuses a sidecar of another child, so a
/// Session that was relaunched meanwhile stays with its new owner.
pub fn take_over_runtime_state(
    sessions_dir: &Path,
    session_id: &str,
    launched_by: u32,
    child: TakenOverChild,
    host_pid: u32,
    host_started_at: u64,
) -> io::Result<SessionRuntimeState> {
    with_session_path_lease(sessions_dir, session_id, |state| {
        match state {
            SessionPathState::Present(_) => {}
            SessionPathState::Missing => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "agent Session is missing",
                ))
            }
            SessionPathState::Error(error) => return Err(error),
        }
        let current = load_redirect(sessions_dir, session_id)
            .filter(|redirect| redirect.from == launched_by)
            .map_or(launched_by, |redirect| redirect.to);
        let old_path = runtime_state_path_for_pid(sessions_dir, current, session_id);
        let new_path = runtime_state_path_for_pid(sessions_dir, host_pid, session_id);
        let _old_writer = runtime_writer_lease(&old_path)?;
        let mut runtime = SessionRuntimeState::load(&old_path)?;
        if runtime.child_pid != Some(child.pid)
            || runtime.child_started_at != Some(child.started_at)
            || runtime.runtime_incarnation != Some(child.incarnation)
        {
            return Err(io::Error::other(
                "runtime state describes another agent process",
            ));
        }
        runtime.host_started_at = Some(host_started_at);
        if current == host_pid {
            return Ok(runtime);
        }
        {
            let writer = runtime_writer_lease(&new_path)?;
            let _publication = runtime_publication_lease(&new_path)?;
            writer.save(&runtime)?;
        }
        let redirect = redirect_path(sessions_dir, session_id);
        let staged = redirect.with_extension("tmp");
        fs::create_dir_all(redirect.parent().expect("redirect directory"))?;
        fs::write(
            &staged,
            serde_json::to_vec(&Redirect {
                from: launched_by,
                to: host_pid,
            })
            .map_err(io::Error::other)?,
        )?;
        fs::rename(&staged, &redirect)?;
        // A reader that finds both would see one of them with a dead host.
        fs::remove_file(&old_path)?;
        Ok(runtime)
    })
}

/// The current location of the sidecar at `path`, which an agent received
/// when it was started. Returns `None` while it is still there.
pub fn moved_runtime_state_path(path: &Path) -> Option<PathBuf> {
    let session_id = path.file_stem()?.to_str()?;
    let namespace = path.parent()?;
    let from = namespace.file_name()?.to_str()?.parse::<u32>().ok()?;
    let root = namespace.parent()?;
    let redirect = load_redirect(root.parent()?, session_id)?;
    (redirect.from == from && redirect.to != from).then(|| {
        root.join(redirect.to.to_string())
            .join(path.file_name().expect("checked file stem"))
    })
}

/// Forget where a Session's sidecar went once its agent ended.
pub fn forget_moved_runtime_state(sessions_dir: &Path, session_id: &str) -> io::Result<()> {
    match fs::remove_file(redirect_path(sessions_dir, session_id)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentId, AgentStatus, Session};

    const CHILD: TakenOverChild = TakenOverChild {
        pid: 41,
        started_at: 5,
        incarnation: 3,
    };

    fn fixture() -> (tempfile::TempDir, String, PathBuf) {
        let sessions = tempfile::tempdir().unwrap();
        let session = Session::new(sessions.path(), "work/seat", AgentId::Codex);
        session.save(sessions.path()).unwrap();
        let path = runtime_state_path_for_pid(sessions.path(), 100, &session.id);
        let mut runtime = SessionRuntimeState::new(AgentStatus::WaitingInput);
        runtime.child_pid = Some(CHILD.pid);
        runtime.child_started_at = Some(CHILD.started_at);
        runtime.runtime_incarnation = Some(CHILD.incarnation);
        runtime.host_started_at = Some(1);
        runtime.save(&path).unwrap();
        (sessions, session.id, path)
    }

    #[test]
    fn the_agents_original_path_follows_every_takeover() {
        let (sessions, id, original) = fixture();
        assert_eq!(moved_runtime_state_path(&original), None);
        for (host, started) in [(200, 2), (300, 3)] {
            let runtime =
                take_over_runtime_state(sessions.path(), &id, 100, CHILD, host, started).unwrap();
            assert_eq!(runtime.status, AgentStatus::WaitingInput);
            let moved = moved_runtime_state_path(&original).unwrap();
            assert_eq!(
                moved,
                runtime_state_path_for_pid(sessions.path(), host, &id)
            );
            let saved = SessionRuntimeState::load(&moved).unwrap();
            assert_eq!(saved.host_started_at, Some(started));
            assert_eq!(saved.child_pid, Some(CHILD.pid));
        }
        assert!(!original.exists());
        assert!(!runtime_state_path_for_pid(sessions.path(), 200, &id).exists());

        // The Session's next launch has a namespace of its own.
        let relaunched = runtime_state_path_for_pid(sessions.path(), 400, &id);
        assert_eq!(moved_runtime_state_path(&relaunched), None);
        forget_moved_runtime_state(sessions.path(), &id).unwrap();
        forget_moved_runtime_state(sessions.path(), &id).unwrap();
        assert_eq!(moved_runtime_state_path(&original), None);
    }

    #[test]
    fn another_childs_state_is_not_taken_over() {
        let (sessions, id, original) = fixture();
        let other = TakenOverChild {
            started_at: 6,
            ..CHILD
        };
        assert!(take_over_runtime_state(sessions.path(), &id, 100, other, 200, 2).is_err());
        assert!(original.exists());
        assert_eq!(moved_runtime_state_path(&original), None);
    }
}
