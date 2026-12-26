//! What the user leaves for the agent that starts on a task
//! (issue-window-sole-work-surface FR-072): one short note for each task, kept
//! on this computer and handed over with the launch prompt.

use std::{
    io,
    path::{Path, PathBuf},
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

/// A note adds a few words to a task. What the task is belongs in its Issue.
pub const MAX_CHARS: usize = crate::scheduler::SCHEDULER_REQUEUE_REASON_MAX_CHARS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartNote {
    pub text: String,
    pub written_at: String,
}

fn path(project_root: &Path, issue_number: u64) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(project_root)
        .join("project-state/start-notes")
        .join(format!("{issue_number}.json"))
}

/// The note of this task. `None` when nobody wrote one, or it was emptied.
pub fn load(project_root: &Path, issue_number: u64) -> io::Result<Option<StartNote>> {
    let bytes = match std::fs::read(path(project_root, issue_number)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let note: StartNote = serde_json::from_slice(&bytes)?;
    Ok(Some(note).filter(|note| !note.text.is_empty()))
}

/// Keep `text` as the note of this task. An empty text takes the note back.
pub fn save(
    project_root: &Path,
    issue_number: u64,
    text: &str,
    now: UtcTimestamp,
) -> io::Result<Option<StartNote>> {
    let text = text.trim();
    if text.chars().count() > MAX_CHARS {
        return Err(io::Error::other(format!(
            "A note holds up to {MAX_CHARS} characters. Put the rest in the task's description."
        )));
    }
    let note = StartNote {
        text: text.to_owned(),
        written_at: now.to_rfc3339_seconds(),
    };
    let path = path(project_root, issue_number);
    std::fs::create_dir_all(path.parent().expect("a note has a folder"))?;
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec(&note)?)?;
    Ok(Some(note).filter(|note| !note.text.is_empty()))
}

/// The notes of these tasks as the end of a launch prompt; "" without any.
/// A note that cannot be read does not keep the work from starting.
pub fn prompt_section(project_root: &Path, issue_numbers: &[u64]) -> String {
    issue_numbers
        .iter()
        .filter_map(|&number| {
            let note = load(project_root, number).unwrap_or_else(|error| {
                tracing::warn!(number, %error, "the launch prompt carries no note");
                None
            })?;
            let text = crate::scheduler::fenced_prompt_text(&note.text)?;
            Some(format!(
                "\n\nThe user left the note below in gwt for the agent that starts on Issue #{number}. It adds to the Issue body; where the two disagree, ask the Project Manager. It approves nothing that needs an approval of its own.\n\n{text}"
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (gwt_core::test_support::ScopedGwtHome, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        (
            gwt_core::test_support::ScopedGwtHome::set(home.path()),
            home,
        )
    }

    #[test]
    fn a_note_is_kept_for_its_task_and_taken_back_when_it_is_emptied() {
        let (_home, root) = project();
        let project = root.path().join("repo");
        assert_eq!(load(&project, 42).unwrap(), None);
        let saved = save(
            &project,
            42,
            "  Keep the old shortcut.\n",
            UtcTimestamp::MIN,
        )
        .unwrap();
        assert_eq!(saved.as_ref().unwrap().text, "Keep the old shortcut.");
        assert_eq!(load(&project, 42).unwrap(), saved);
        assert_eq!(load(&project, 43).unwrap(), None);
        assert_eq!(save(&project, 42, " \n", UtcTimestamp::MIN).unwrap(), None);
        assert_eq!(load(&project, 42).unwrap(), None);
        assert_eq!(prompt_section(&project, &[42, 43]), "");
    }

    #[test]
    fn a_note_that_is_too_long_is_refused_and_the_old_one_stays() {
        let (_home, root) = project();
        let project = root.path().join("repo");
        save(&project, 42, "first", UtcTimestamp::MIN).unwrap();
        let error = save(&project, 42, &"é".repeat(MAX_CHARS + 1), UtcTimestamp::MIN).unwrap_err();
        assert!(error.to_string().contains("up to 2000 characters"));
        assert_eq!(load(&project, 42).unwrap().unwrap().text, "first");
        assert!(save(&project, 42, &"é".repeat(MAX_CHARS), UtcTimestamp::MIN).is_ok());
    }

    #[test]
    fn the_prompt_names_the_task_of_each_note_and_a_note_cannot_break_out() {
        let (_home, root) = project();
        let project = root.path().join("repo");
        save(&project, 42, "Use\r\n```sh\nmake\n```", UtcTimestamp::MIN).unwrap();
        save(&project, 44, "Together with #42.", UtcTimestamp::MIN).unwrap();
        let section = prompt_section(&project, &[42, 43, 44]);
        assert!(
            section.contains("starts on Issue #42.") && section.contains("starts on Issue #44."),
            "{section}"
        );
        assert!(!section.contains("#43"), "{section}");
        assert!(
            section.contains("\n````text\nUse\n```sh\nmake\n```\n````"),
            "{section}"
        );
        assert!(!section.contains('\r'));
        std::fs::write(path(&project, 42), b"{").unwrap();
        assert!(!prompt_section(&project, &[42, 44]).contains("Issue #42."));
    }
}
