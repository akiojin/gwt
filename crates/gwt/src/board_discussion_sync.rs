//! What is left of the older copy of Board posts to GitHub Discussions
//! (board-remote-discussion-sync FR-038): the word that it ended, and the
//! child process that the Board's own sharing runs its rounds in.
use std::{
    io::{ErrorKind, Write},
    path::Path,
};

use gwt_config::ProjectBoardConfig;
use gwt_core::coordination;

/// Written by every round of the copy, so it says that this computer copied.
const STATE_FILE: &str = "discussion-topics-sync.json";
const TOLD_FILE: &str = "discussion-copy-ended";

/// Tell once, on a computer that copied this project's posts, that the copy
/// ended. The saved choice and what is on GitHub stay as they are.
pub fn take_ended_notice(root: &Path) -> Option<String> {
    let binding =
        ProjectBoardConfig::load_from_work_dir(&gwt_core::paths::gwt_repo_local_work_dir(root))
            .github_discussion?;
    let dir = coordination::coordination_dir(root);
    if !dir.join(STATE_FILE).is_file() || crate::board_discussions::is_enabled(root) {
        return None;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(TOLD_FILE))
    {
        Ok(_) => Some(format!(
            "gwt no longer copies decisions, blockers and handoffs to {}/{}. What is there stays. \
             To share messages again, turn it on in Settings, under Notifications & messages.",
            binding.owner, binding.repo
        )),
        Err(error) => {
            if error.kind() != ErrorKind::AlreadyExists {
                tracing::warn!(%error, "cannot note that the end of the Board copy was told");
            }
            None
        }
    }
}

/// Run `board.sync` in a short-lived child that owns its own lock and timeouts.
pub(crate) fn start_sync(root: &Path, retry: bool) -> Option<std::process::Child> {
    let bin = std::env::current_exe()
        .ok()
        .map(|p| crate::cli::gwtd_resolver::gwtd_companion_path(&p))
        .filter(|p| p.is_file())
        .or_else(crate::cli::gwtd_resolver::resolve_gwtd_path)?;
    use std::process::Stdio;
    let mut command = gwt_core::process::hidden_command(bin);
    let mut child = command
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let request = serde_json::json!({
            "schema_version": 1,
            "operation": "board.sync",
            "params": if retry { serde_json::json!({ "retry": true }) } else { serde_json::json!({}) },
        });
        let _ = writeln!(stdin, "{request}");
    }
    Some(child)
}

/// [`start_sync`] for callers that do not wait for the round.
#[cfg(not(test))]
pub(crate) fn spawn_sync(root: &Path, retry: bool) {
    if let Some(mut child) = start_sync(root, retry) {
        // Start the child before returning from a short-lived CLI process.
        // Only reaping is delegated to a thread; it never holds up the caller.
        let _ = std::thread::Builder::new()
            .name("gwt-board-discussion-reap".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_the_copy_is_told_once_and_only_where_it_ran() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let work = gwt_core::paths::gwt_repo_local_work_dir(root.path());
        std::fs::create_dir_all(&work).unwrap();
        let board = work.join("board.toml");
        let saved = "[github_discussion]\nowner = \"example\"\nrepo = \"project\"\n";
        std::fs::write(&board, saved).unwrap();
        // The choice came with the repository; this computer never copied.
        assert_eq!(take_ended_notice(root.path()), None);

        let dir = coordination::coordination_dir(root.path());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(STATE_FILE), "{}").unwrap();
        let told = take_ended_notice(root.path()).unwrap();
        assert!(told.contains("example/project"), "{told}");
        assert_eq!(take_ended_notice(root.path()), None);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), saved);
        assert!(dir.join(STATE_FILE).is_file());

        std::fs::remove_file(&board).unwrap();
        std::fs::remove_file(dir.join(TOLD_FILE)).unwrap();
        assert_eq!(take_ended_notice(root.path()), None);
    }
}
