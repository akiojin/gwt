//! A copy of the last `current.json` that gwt could read, and the person's way
//! back to it once the file cannot be read any more.
//!
//! `works.json` needs none: it is rebuilt from the Work events. Nothing goes
//! back by itself, and the unreadable file is kept beside the restored one.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use sha2::{Digest as _, Sha256};

use super::persistence::{
    load_workspace_projection_from_path, with_workspace_current_and_work_items_lock, write_atomic,
};
use crate::{
    error::{GwtError, Result, WorkspaceStateLoadError, WorkspaceStateLoadErrorKind},
    paths::{
        gwt_workspace_projection_path_for_repo_path, gwt_workspace_work_items_path_for_repo_path,
    },
};

/// The record changes with every report of an agent; its copy does not have to.
const COPY_EVERY: Duration = Duration::from_secs(10 * 60);

fn copy_path(current: &Path) -> PathBuf {
    current.with_file_name("current.readable-copy.json")
}

fn copied_at(copy: &Path) -> Option<SystemTime> {
    fs::metadata(copy).and_then(|copy| copy.modified()).ok()
}

/// Copy the record that was just read, unless the copy is recent enough.
pub fn keep_readable_copy(repo_path: &Path) -> Result<()> {
    keep_copy_of(
        &gwt_workspace_projection_path_for_repo_path(repo_path),
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        SystemTime::now(),
    )
}

fn keep_copy_of(current: &Path, work_items: &Path, now: SystemTime) -> Result<()> {
    let copy = copy_path(current);
    // A time after now comes from a clock that was set back.
    let recent = || {
        copied_at(&copy)
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age < COPY_EVERY)
    };
    if recent() {
        return Ok(());
    }
    // Two reads may find the copy old at once, and a person may be going back
    // to it right now.
    with_workspace_current_and_work_items_lock(current, work_items, || {
        if recent() {
            return Ok(());
        }
        copy_record(current, &copy)
    })
}

fn copy_record(current: &Path, copy: &Path) -> Result<()> {
    let bytes = match fs::read(current) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    // It may have changed since it was read: only what can be read is copied.
    serde_json::from_slice::<super::WorkspaceProjection>(&bytes)
        .map_err(|error| WorkspaceStateLoadError::json(current, error))?;
    write_atomic(copy, &bytes)
}

/// Unix time of the copy that can take the place of the unreadable record.
/// `None` when this error is not one that a copy solves. Reads no contents.
pub fn readable_copy_for(repo_path: &Path, error: &WorkspaceStateLoadError) -> Option<u64> {
    let current = gwt_workspace_projection_path_for_repo_path(repo_path);
    if error.kind != WorkspaceStateLoadErrorKind::Malformed || error.path != current {
        return None;
    }
    copied_second(&copy_path(&current))
}

fn copied_second(copy: &Path) -> Option<u64> {
    Some(copied_at(copy)?.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// Put the copy in the place of a record that is not JSON any more. The person
/// asked for the copy of `copy_from`, and for no other. Returns where the unreadable record is kept, or `None` when
/// the record can be read by now.
pub fn restore_readable_copy(repo_path: &Path, copy_from: u64) -> Result<Option<PathBuf>> {
    restore_copy_of(
        &gwt_workspace_projection_path_for_repo_path(repo_path),
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        copy_from,
    )
}

fn restore_copy_of(current: &Path, work_items: &Path, copy_from: u64) -> Result<Option<PathBuf>> {
    with_workspace_current_and_work_items_lock(current, work_items, || {
        match load_workspace_projection_from_path(current) {
            Ok(_) => return Ok(None),
            Err(GwtError::WorkspaceStateLoad(error))
                if error.kind == WorkspaceStateLoadErrorKind::Malformed => {}
            Err(error) => return Err(error),
        }
        let copy = copy_path(current);
        let Some(_) = load_workspace_projection_from_path(&copy)? else {
            return Err(GwtError::Other("gwt has no copy of this record".into()));
        };
        if copied_second(&copy) != Some(copy_from) {
            return Err(GwtError::Other(
                "gwt made another copy since. Check its time and press again.".into(),
            ));
        }
        let readable = fs::read(&copy)?;
        let unreadable = fs::read(current)?;
        let kept = current.with_file_name(format!(
            "current.unreadable-{}.json",
            &hex::encode(Sha256::digest(&unreadable))[..16]
        ));
        write_atomic(&kept, &unreadable)?;
        if fs::read(&kept)? != unreadable {
            return Err(GwtError::Other(
                "the unreadable record could not be kept, so nothing was changed".into(),
            ));
        }
        write_atomic(current, &readable)?;
        Ok(Some(kept))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(title: &str) -> Vec<u8> {
        let mut projection = super::super::WorkspaceProjection::default_for_project("/repo");
        projection.title = title.into();
        serde_json::to_vec(&projection).unwrap()
    }

    fn title(path: &Path) -> String {
        load_workspace_projection_from_path(path)
            .unwrap()
            .unwrap()
            .title
    }

    #[test]
    fn the_copy_takes_the_place_and_the_unreadable_record_stays() {
        let home = tempfile::tempdir().unwrap();
        let current = home.path().join("project-state/current.json");
        let works = current.with_file_name("works.json");
        write_atomic(&current, &record("before")).unwrap();
        keep_copy_of(&current, &works, SystemTime::now()).unwrap();

        // The copy is not made anew each time the record changes.
        write_atomic(&current, &record("a minute later")).unwrap();
        keep_copy_of(&current, &works, SystemTime::now()).unwrap();
        assert_eq!(title(&copy_path(&current)), "before");
        let later = SystemTime::now() + COPY_EVERY;
        keep_copy_of(&current, &works, later).unwrap();
        assert_eq!(title(&copy_path(&current)), "a minute later");

        // Half a file is neither copied nor lost.
        let half = &record("cut off")[..20];
        fs::write(&current, half).unwrap();
        assert!(keep_copy_of(&current, &works, later + COPY_EVERY).is_err());
        assert_eq!(title(&copy_path(&current)), "a minute later");
        let shown = copied_second(&copy_path(&current)).unwrap();
        assert!(restore_copy_of(&current, &works, shown - 1).is_err());
        assert_eq!(fs::read(&current).unwrap(), half, "another copy was shown");
        let kept = restore_copy_of(
            &current,
            &works,
            copied_second(&copy_path(&current)).unwrap_or(0),
        )
        .unwrap()
        .unwrap();
        assert_eq!(fs::read(&kept).unwrap(), half);
        assert_eq!(title(&current), "a minute later");

        // A second press finds nothing left to do.
        assert_eq!(
            restore_copy_of(
                &current,
                &works,
                copied_second(&copy_path(&current)).unwrap_or(0)
            )
            .unwrap(),
            None
        );
        assert_eq!(fs::read(&kept).unwrap(), half);
    }

    #[test]
    fn nothing_is_replaced_without_a_copy_or_by_a_record_of_another_version() {
        let home = tempfile::tempdir().unwrap();
        let current = home.path().join("project-state/current.json");
        let works = current.with_file_name("works.json");
        write_atomic(&current, b"{").unwrap();
        assert!(restore_copy_of(
            &current,
            &works,
            copied_second(&copy_path(&current)).unwrap_or(0)
        )
        .is_err());
        assert_eq!(fs::read(&current).unwrap(), b"{");

        // JSON of another version is not broken: a newer gwt still reads it.
        write_atomic(&copy_path(&current), &record("old")).unwrap();
        write_atomic(&current, b"{\"id\": 7}").unwrap();
        assert!(restore_copy_of(
            &current,
            &works,
            copied_second(&copy_path(&current)).unwrap_or(0)
        )
        .is_err());
        assert_eq!(fs::read(&current).unwrap(), b"{\"id\": 7}");
    }
}
