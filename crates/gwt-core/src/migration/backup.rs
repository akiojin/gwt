//! Full-tree backup and restore for the migration's `.gwt-migration-backup/`
//! directory (Phase 4 of the build plan).

use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub enum BackupError {
    Io(io::Error),
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "backup io error: {e}"),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<io::Error> for BackupError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// The directory name reserved for migration backups under `<project_root>`.
pub const BACKUP_DIR_NAME: &str = ".gwt-migration-backup";
const EXTERNAL_BACKUPS_DIR_NAME: &str = ".external-worktrees";

/// Snapshot returned by [`create`]; used by rollback to find the source.
#[derive(Debug, Clone)]
pub struct BackupSnapshot {
    pub project_root: PathBuf,
    pub backup_dir: PathBuf,
    pub external_roots: Vec<ExternalBackupSnapshot>,
    /// The project's `remote.origin.fetch` value captured *before* the
    /// migration normalizes a `--single-branch` refspec to the wildcard form
    /// (SPEC-1934 US-7 / FR-033). `None` when the origin already used the
    /// wildcard form, had no `fetch` entry, or no `origin` remote exists, so
    /// rollback knows there is nothing to restore. The executor populates this
    /// right before `gwt_git::migration::normalize_fetch_refspec` runs;
    /// [`super::rollback::rollback_migration`] writes it back on failure.
    pub pre_normalize_fetch_refspec: Option<String>,
}

/// Backup copy for a linked worktree that lives outside `project_root`.
#[derive(Debug, Clone)]
pub struct ExternalBackupSnapshot {
    pub original_path: PathBuf,
    pub backup_path: PathBuf,
}

/// Create a full snapshot of `project_root` into
/// `<project_root>/.gwt-migration-backup/`. Any pre-existing backup directory
/// is renamed with a UTC timestamp suffix so the previous attempt is not
/// silently overwritten.
pub fn create(project_root: &Path) -> Result<BackupSnapshot, BackupError> {
    create_with_external_roots(project_root, &[])
}

/// Create a full project snapshot plus explicit copies of linked worktrees that
/// live outside `project_root`.
pub fn create_with_external_roots(
    project_root: &Path,
    external_roots: &[PathBuf],
) -> Result<BackupSnapshot, BackupError> {
    let backup_dir = project_root.join(BACKUP_DIR_NAME);

    if backup_dir.exists() {
        let stamped = project_root.join(format!(
            "{BACKUP_DIR_NAME}-{}",
            crate::timestamp::UtcTimestamp::now()
                .utc_datetime()
                .format(time::macros::format_description!(
                    "[year][month][day]T[hour][minute][second]"
                ))
                .expect("format UTC backup timestamp")
        ));
        fs::rename(&backup_dir, &stamped)?;
    }

    fs::create_dir_all(&backup_dir)?;
    copy_dir_contents(project_root, &backup_dir, &[BACKUP_DIR_NAME])?;

    let mut external_snapshots = Vec::with_capacity(external_roots.len());
    for (index, external_root) in external_roots.iter().enumerate() {
        if !external_root.exists() {
            continue;
        }
        let backup_path = backup_dir
            .join(EXTERNAL_BACKUPS_DIR_NAME)
            .join(format!("{index}-{}", backup_name(external_root)));
        copy_dir_contents(external_root, &backup_path, &[])?;
        external_snapshots.push(ExternalBackupSnapshot {
            original_path: external_root.clone(),
            backup_path,
        });
    }

    Ok(BackupSnapshot {
        project_root: project_root.to_path_buf(),
        backup_dir,
        external_roots: external_snapshots,
        pre_normalize_fetch_refspec: None,
    })
}

/// Replay a snapshot back into `snapshot.project_root`. Files added since the
/// snapshot are removed (excluding the backup directory itself) and the
/// backup contents are copied back into place.
pub fn restore(snapshot: &BackupSnapshot) -> Result<(), BackupError> {
    let project_root = &snapshot.project_root;
    let backup_dir = &snapshot.backup_dir;
    let backup_name = backup_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(BACKUP_DIR_NAME)
        .to_string();

    // Step 1: remove every entry in project_root except the backup directory.
    if let Ok(entries) = fs::read_dir(project_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy() == backup_name {
                continue;
            }
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.file_type().is_symlink() {
                remove_symlink(&path)?;
            } else if metadata.is_file() {
                fs::remove_file(&path)?;
            } else if metadata.is_dir() {
                fs::remove_dir_all(&path)?;
            }
        }
    }

    // Step 2: copy backup contents back to project root.
    copy_dir_contents(backup_dir, project_root, &[EXTERNAL_BACKUPS_DIR_NAME])?;

    for external in &snapshot.external_roots {
        remove_path_if_exists(&external.original_path)?;
        if let Some(parent) = external.original_path.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_dir_contents(&external.backup_path, &external.original_path, &[])?;
    }

    Ok(())
}

/// Delete a backup snapshot (called from the Cleanup phase on success).
pub fn discard(snapshot: BackupSnapshot) -> Result<(), BackupError> {
    if snapshot.backup_dir.exists() {
        fs::remove_dir_all(&snapshot.backup_dir)?;
    }
    Ok(())
}

/// Recursively copy the contents of `src` into `dst`, skipping any top-level
/// entry whose file name matches `excluded`.
fn copy_dir_contents(src: &Path, dst: &Path, excluded: &[&str]) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if excluded.iter().any(|e| **e == *name_str) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let metadata = fs::symlink_metadata(&from)?;
        let file_type = metadata.file_type();

        if file_type.is_symlink() {
            copy_symlink(&from, &to)?;
            continue;
        }
        if file_type.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let metadata = fs::symlink_metadata(&from)?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            copy_symlink(&from, &to)?;
            continue;
        }
        if file_type.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Recreate the link itself. Its target is never read or copied, so a link
/// that points outside the project, or nowhere, survives a rollback as it was.
#[cfg(unix)]
fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file, FileTypeExt};

    let target = fs::read_link(from)?;
    if fs::symlink_metadata(from)?.file_type().is_symlink_dir() {
        symlink_dir(target, to)
    } else {
        symlink_file(target, to)
    }
}

fn remove_symlink(path: &Path) -> io::Result<()> {
    // Windows removes a link to a directory as a directory.
    fs::remove_file(path).or_else(|error| fs::remove_dir(path).map_err(|_| error))
}

fn remove_path_if_exists(path: &Path) -> io::Result<()> {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if metadata.file_type().is_symlink() {
        remove_symlink(path)
    } else if metadata.is_file() {
        fs::remove_file(path)
    } else if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        Ok(())
    }
}

fn backup_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("worktree")
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}
