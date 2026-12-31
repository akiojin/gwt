//! The pictures that a person sent to the PM of a project, for the chat that
//! shows them (pm-conversation-home FR-063). They stay where the PM reads them;
//! nothing is copied.

use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{PoisonError, RwLock},
};

use crate::{pm_registry::pm_worktree_path_for_repo_path, project_pictures::kind_of};

pub const ROUTE: &str = "/pm-pictures/{project}/{name}";
/// Larger ones are shown by their name.
const MAX_BYTES: u64 = 50 * 1024 * 1024;

/// The projects whose chats were read, by their key.
static ROOTS: RwLock<Option<HashMap<String, PathBuf>>> = RwLock::new(None);

/// The chat of this project is about to be shown.
pub fn note(project: &str, root: &Path) {
    let known = |roots: &Option<HashMap<_, PathBuf>>| {
        roots.as_ref().and_then(|roots| roots.get(project)) == Some(&root.to_path_buf())
    };
    if known(&ROOTS.read().unwrap_or_else(PoisonError::into_inner)) {
        return;
    }
    let mut roots = ROOTS.write().unwrap_or_else(PoisonError::into_inner);
    roots
        .get_or_insert_default()
        .insert(project.to_owned(), root.to_owned());
}

/// A name that gwt gives such a file: what it was uploaded as, then its own.
fn is_name(name: &str) -> bool {
    name.split_once('-').is_some_and(|(upload, own)| {
        upload.len() == 32
            && (upload.bytes()).all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            && !own.is_empty()
            && !own.contains(['/', '\\', ':', '\0'])
    })
}

/// A picture that was sent to the PM of `project`, and what kind it is.
pub fn read(project: &str, name: &str) -> Option<(&'static str, Vec<u8>)> {
    if !is_name(name) {
        return None;
    }
    let roots = ROOTS.read().unwrap_or_else(PoisonError::into_inner);
    let root = roots.as_ref()?.get(project)?.clone();
    drop(roots);
    read_in(&pm_worktree_path_for_repo_path(&root), name)
}

fn read_in(worktree: &Path, name: &str) -> Option<(&'static str, Vec<u8>)> {
    let path = worktree.join(".gwt/drop-files").join(name);
    let found = std::fs::symlink_metadata(&path).ok()?;
    if !found.is_file() || found.len() > MAX_BYTES {
        return None;
    }
    let mut content = Vec::new();
    File::open(&path)
        .ok()?
        .take(MAX_BYTES)
        .read_to_end(&mut content)
        .ok()?;
    // One that can hold a script is shown by its name.
    let kind = kind_of(&content).filter(|kind| {
        matches!(
            *kind,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        )
    })?;
    Some((kind, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n....";
    const UPLOAD: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn only_pictures_that_were_sent_to_the_pm_are_read() {
        let temp = tempfile::tempdir().unwrap();
        let files = temp.path().join(".gwt/drop-files");
        std::fs::create_dir_all(&files).unwrap();
        let name = |own: &str| format!("{UPLOAD}-{own}");
        std::fs::write(files.join(name("shot.png")), PNG).unwrap();
        std::fs::write(files.join(name("page.svg")), "<svg onload=\"x()\"/>").unwrap();
        std::fs::write(files.join(name("notes.png")), "words").unwrap();
        std::fs::write(temp.path().join("secret"), PNG).unwrap();
        assert_eq!(
            read_in(temp.path(), &name("shot.png")),
            Some(("image/png", PNG.to_vec()))
        );
        for own in ["page.svg", "notes.png", "gone.png"] {
            assert_eq!(read_in(temp.path(), &name(own)), None, "{own}");
        }
        #[cfg(unix)]
        {
            let link = files.join(name("link.png"));
            std::os::unix::fs::symlink(temp.path().join("secret"), link).unwrap();
            assert_eq!(read_in(temp.path(), &name("link.png")), None);
        }
        assert!(is_name(&name("画面 1.png")));
        for name in [
            "shot.png",
            "../secret",
            &name("../../../secret"),
            &name("..\\secret"),
            &name(""),
            &UPLOAD.to_uppercase(),
        ] {
            assert!(!is_name(name), "{name}");
        }
        assert_eq!(read("0123456789abcdef", &name("shot.png")), None);
    }
}
