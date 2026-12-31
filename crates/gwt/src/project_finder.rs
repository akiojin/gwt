//! The folders a person can open as a project without typing where they are
//! (first-run-setup FR-049): the ones under Git beside the projects of this
//! computer.

use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use gwt_core::timestamp::UtcTimestamp;

use crate::protocol::FoundFolderView;

/// The most entries read in one folder, and folders listed in all.
const ENTRIES_READ: usize = 500;
const FOLDERS_LISTED: usize = 200;

/// A project gwt has a record of: its folder, its key, and whether it is open.
pub type KnownProject = (PathBuf, String, bool);

/// Whether `folder` is a checkout, or a gwt project with its record inside.
/// Unlike opening it, this looks at names only and never at a parent.
fn under_git(folder: &Path) -> bool {
    folder.join(".git").exists()
        || folder.file_name().is_some_and(|name| {
            let record = folder.join(format!("{}.git", name.to_string_lossy()));
            record.join("HEAD").is_file()
        })
}

/// The folders under Git directly in `place`, where new projects go, and beside
/// the `known` projects, the one that changed last first. Hidden folders are
/// left out, and nothing deeper is read.
pub fn project_folders(place: Option<PathBuf>, known: &[KnownProject]) -> Vec<FoundFolderView> {
    let beside = known
        .iter()
        .filter_map(|(path, ..)| path.parent().map(Path::to_path_buf));
    let mut seen = std::collections::HashSet::new();
    let mut found: Vec<_> = place
        // As the projects are recorded, so that no folder is listed twice.
        .map(|place| crate::home_path::physical(&place))
        .into_iter()
        .chain(beside)
        .filter(|place| seen.insert(place.clone()))
        .filter_map(|place| std::fs::read_dir(place).ok())
        .flat_map(|entries| entries.flatten().take(ENTRIES_READ))
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            let path = entry.path();
            if name.starts_with('.') || !path.is_dir() || !under_git(&path) {
                return None;
            }
            let changed = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|since| since.as_secs() as i64);
            Some((changed, name, path))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found
        .into_iter()
        .take(FOLDERS_LISTED)
        .map(|(changed, name, path)| {
            let project = known.iter().find(|(folder, ..)| *folder == path);
            FoundFolderView {
                name,
                project_key: project.map(|(_, key, _)| key.clone()),
                open: project.is_some_and(|(.., open)| *open),
                asks_trust: project.is_some() && crate::project_trust::was_taken_back(&path),
                path: crate::home_path::shown(&path),
                updated_at: changed
                    .and_then(UtcTimestamp::from_unix_seconds)
                    .map(UtcTimestamp::to_rfc3339),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_under_git_are_found_beside_projects_without_going_deeper() {
        let temp = tempfile::tempdir().unwrap();
        let at = |path: &str| {
            std::fs::create_dir_all(temp.path().join(path)).unwrap();
        };
        at("checkout/.git");
        at("laid-out/laid-out.git");
        std::fs::write(temp.path().join("laid-out/laid-out.git/HEAD"), "").unwrap();
        at("plain/inner/.git");
        at(".hidden/.git");
        std::fs::write(temp.path().join("notes.txt"), "").unwrap();
        let known = [(temp.path().join("laid-out"), "key".to_string(), true)];
        let found = project_folders(None, &known);
        let mut names: Vec<_> = found.iter().map(|folder| folder.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["checkout", "laid-out"]);
        for folder in &found {
            assert_eq!(folder.project_key.is_some(), folder.name == "laid-out");
            assert_eq!(folder.open, folder.name == "laid-out");
            assert!(folder.updated_at.is_some());
        }
        assert_eq!(project_folders(Some(temp.path().into()), &[]).len(), 2);
        assert!(project_folders(Some(temp.path().join("gone")), &[]).is_empty());
    }
}
