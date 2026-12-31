//! The project memory log on disk, for the person's list of it (SPEC
//! lessons-semantic-search FR-036〜FR-041). What an entry is, and what a
//! change does to the text, is in [`gwt_core::project_memory`].

use std::{fs, io, path::Path};

use gwt_core::{
    paths::{gwt_work_notes_memory_path, resolve_work_notes_memory_read_path},
    project_memory::{apply, view, ForgottenMemory, MemoryChange, MemoryView},
};

/// More entries than this in one answer would only be scrolled past.
const MAX_ENTRIES: usize = 500;

/// Read the log. A project without one has an empty memory.
pub fn load(repo_root: &Path, query: &str, limit: usize) -> Result<MemoryView, String> {
    let content = read(&resolve_work_notes_memory_read_path(repo_root))
        .map_err(|error| format!("The project memory could not be read: {error}"))?;
    Ok(view(&content, query, limit.min(MAX_ENTRIES)))
}

/// Make one change the person asked for. Nothing else in the log changes, and
/// an agent that adds an entry at the same moment waits for it.
pub fn change(repo_root: &Path, change: &MemoryChange) -> Result<Option<ForgottenMemory>, String> {
    let path = gwt_work_notes_memory_path(repo_root);
    crate::work_notes::with_work_notes_lock(repo_root, || {
        crate::work_notes::migrate_memory_into_home(repo_root)?;
        let changed = match apply(&read(&path)?, change) {
            Ok(changed) => changed,
            Err(refusal) => return Ok(Err(refusal.to_string())),
        };
        gwt_core::atomic_file::write_atomic(&path, changed.content.as_bytes())?;
        Ok(Ok(changed.forgotten))
    })
    .unwrap_or_else(|error| Err(format!("The project memory was not changed: {error}")))
}

fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        content => content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    #[test]
    fn a_change_is_kept_and_the_file_of_the_repository_stays_as_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let legacy = gwt_core::paths::gwt_repo_local_memory_path(&repo);
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        assert_eq!(load(&repo, "", 20), Ok(MemoryView::default()));

        let log = "# Memory\n\n## 2026-12-01 — One\n\nText.\n\n## 2026-12-02 — Two\n\nText.\n";
        fs::write(&legacy, log).unwrap();
        let entries = load(&repo, "", 20).unwrap().entries;
        assert_eq!(entries[0].title, "Two");

        let forget = MemoryChange::Forget {
            id: entries[0].id.clone(),
        };
        let forgotten = change(&repo, &forget).unwrap().unwrap();
        assert_eq!(load(&repo, "", 20).unwrap().total, 1);
        assert_eq!(fs::read_to_string(&legacy).unwrap(), log);
        assert!(change(&repo, &forget).unwrap_err().contains("meanwhile"));

        assert_eq!(change(&repo, &MemoryChange::Restore(forgotten)), Ok(None));
        let home = gwt_work_notes_memory_path(&repo);
        assert_eq!(fs::read_to_string(home).unwrap(), log);
    }

    #[test]
    fn a_log_that_cannot_be_read_is_never_written_over() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let path = gwt_work_notes_memory_path(&repo);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"## One\n\n\xff\n").unwrap();
        assert!(load(&repo, "", 20)
            .unwrap_err()
            .starts_with("The project memory could not be read"));
        let forget = MemoryChange::Forget { id: "x".into() };
        assert!(change(&repo, &forget)
            .unwrap_err()
            .starts_with("The project memory was not changed"));
        assert_eq!(fs::read(&path).unwrap(), b"## One\n\n\xff\n");
    }
}
