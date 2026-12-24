//! The terminal output an agent left behind, kept beside its saved Session.
//!
//! A window is not the only place its output may live (SPEC #3340 FR-035):
//! once the window is gone, a Session whose tool keeps no readable
//! conversation has nothing else to show for the work it did.

use std::{
    io::Read as _,
    path::{Path, PathBuf},
};

/// Read bound. The snapshot replays at most a fixed number of lines, so only
/// a damaged file can be larger.
const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

fn directory(sessions_dir: &Path) -> PathBuf {
    sessions_dir.join("output")
}

fn path(sessions_dir: &Path, session_id: &str) -> Option<PathBuf> {
    gwt_agent::validate_session_id_path_component(session_id)
        .is_ok()
        .then(|| directory(sessions_dir).join(format!("{session_id}.ansi")))
}

/// Keep the screen and scrollback this agent ended with.
pub(crate) fn save(sessions_dir: &Path, session_id: &str, snapshot: &[u8]) -> std::io::Result<()> {
    let path = path(sessions_dir, session_id)
        .ok_or_else(|| std::io::Error::other("Session identity is not a file name"))?;
    let directory = directory(sessions_dir);
    std::fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // Terminal output can hold whatever the agent printed.
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    }
    gwt_core::atomic_file::write_atomic(&path, snapshot)
}

/// Terminal bytes that replay the saved output, or `None` when none was kept.
pub fn load(sessions_dir: &Path, session_id: &str) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path(sessions_dir, session_id)?).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_OUTPUT_BYTES).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Drop the output together with the Session record it belongs to.
pub fn forget(sessions_dir: &Path, session_id: &str) -> std::io::Result<()> {
    let Some(path) = path(sessions_dir, session_id) else {
        return Ok(());
    };
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_kept_per_session_until_its_record_is_dropped() {
        let sessions = tempfile::tempdir().unwrap();
        save(sessions.path(), "session-a", b"\x1b[31mfailed\x1b[0m").unwrap();
        assert_eq!(
            load(sessions.path(), "session-a").as_deref(),
            Some(b"\x1b[31mfailed\x1b[0m".as_slice())
        );
        assert_eq!(load(sessions.path(), "session-b"), None);
        forget(sessions.path(), "session-a").unwrap();
        forget(sessions.path(), "session-a").unwrap();
        assert_eq!(load(sessions.path(), "session-a"), None);
    }

    #[test]
    fn a_session_name_cannot_reach_outside_the_output_directory() {
        let sessions = tempfile::tempdir().unwrap();
        std::fs::write(sessions.path().join("secret.ansi"), b"secret").unwrap();
        assert!(save(sessions.path(), "../secret", b"replaced").is_err());
        assert_eq!(load(sessions.path(), "../secret"), None);
        forget(sessions.path(), "../secret").unwrap();
        assert!(sessions.path().join("secret.ansi").exists());
    }
}
