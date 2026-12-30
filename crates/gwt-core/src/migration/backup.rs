//! Full-tree backup and restore for the migration's `.gwt-migration-backup/`
//! directory (Phase 4 of the build plan).

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use super::journal::{self, JournalStage, Leftover, META_DIR_NAME};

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
pub(super) const EXTERNAL_BACKUPS_DIR_NAME: &str = ".external-worktrees";
/// Folders gwt keeps in the project for a layout change: the backup, the
/// earlier ones, and what was set aside. They are never part of the project.
const OWN_DIR_PREFIX: &str = ".gwt-migration-";

/// Whether a top-level entry of a project is one of gwt's own for the change.
pub fn is_own_entry(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().starts_with(OWN_DIR_PREFIX)
}

fn stamp() -> String {
    crate::timestamp::UtcTimestamp::now()
        .utc_datetime()
        .format(time::macros::format_description!(
            "[year][month][day]T[hour][minute][second]"
        ))
        .expect("format UTC backup timestamp")
}

/// `<dir>/<name>-<time>`, with a number when that is taken.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(format!("{name}-{}", stamp()));
    let mut path = first.clone();
    let mut number = 2;
    while fs::symlink_metadata(&path).is_ok() {
        path = first.with_file_name(format!("{name}-{}-{number}", stamp()));
        number += 1;
    }
    path
}

/// Snapshot returned by [`create`]; used by rollback to find the source.
#[derive(Debug, Clone, PartialEq, Eq)]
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

impl BackupSnapshot {
    /// Where the change keeps files while it moves them.
    pub fn evacuation_dir(&self) -> PathBuf {
        self.backup_dir.join(META_DIR_NAME).join("evacuation")
    }
}

/// Backup copy for a linked worktree that lives outside `project_root`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalBackupSnapshot {
    pub original_path: PathBuf,
    pub backup_path: PathBuf,
}

/// Create a full snapshot of `project_root` into
/// `<project_root>/.gwt-migration-backup/`. Any pre-existing backup directory
/// is renamed with a UTC timestamp suffix so the previous attempt is not
/// silently overwritten. One that holds the only good copy of a project whose
/// change stopped half way is refused instead.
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

    if !matches!(journal::leftover(project_root), Leftover::None) {
        return Err(BackupError::Io(io::Error::other(format!(
            "an earlier change of the layout stopped half way, and {} still holds the files",
            backup_dir.display()
        ))));
    }
    if backup_dir.exists() {
        fs::rename(&backup_dir, free_path(project_root, BACKUP_DIR_NAME))?;
    }

    fs::create_dir_all(&backup_dir)?;
    let mut snapshot = BackupSnapshot {
        project_root: project_root.to_path_buf(),
        backup_dir: backup_dir.clone(),
        external_roots: Vec::new(),
        pre_normalize_fetch_refspec: None,
    };
    journal::record(&snapshot, JournalStage::Copying)?;
    copy_dir_contents(project_root, &backup_dir, is_own_entry)?;

    let mut external_snapshots = Vec::with_capacity(external_roots.len());
    for (index, external_root) in external_roots.iter().enumerate() {
        if !external_root.exists() {
            continue;
        }
        let backup_path = backup_dir
            .join(EXTERNAL_BACKUPS_DIR_NAME)
            .join(format!("{index}-{}", backup_name(external_root)));
        copy_dir_contents(external_root, &backup_path, |_| false)?;
        external_snapshots.push(ExternalBackupSnapshot {
            original_path: external_root.clone(),
            backup_path,
        });
    }

    snapshot.external_roots = external_snapshots;
    Ok(snapshot)
}

/// Replay a snapshot back into `snapshot.project_root`. Files added since the
/// snapshot are removed (excluding gwt's own folders) and the backup contents
/// are copied back into place.
pub fn restore(snapshot: &BackupSnapshot) -> Result<(), BackupError> {
    put_back(snapshot, remove_path_if_exists, remove_path_if_exists)
}

/// Like [`restore`], for a run that ended long ago: what is in the project now
/// may hold work done since, so it is moved to the returned folder instead of
/// being removed.
pub fn restore_and_set_aside(snapshot: &BackupSnapshot) -> Result<PathBuf, BackupError> {
    let aside = free_path(
        &snapshot.project_root,
        &format!("{OWN_DIR_PREFIX}set-aside"),
    );
    fs::create_dir_all(&aside)?;
    put_back(
        snapshot,
        |path| {
            let Some(name) = path.file_name() else {
                return Ok(());
            };
            fs::rename(path, aside.join(name))
        },
        // Another place may be on another disk, so the folder stays next to it.
        |path| {
            if fs::symlink_metadata(path).is_err() {
                return Ok(());
            }
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                return Ok(());
            };
            let name = format!("{}.gwt-set-aside", name.to_string_lossy());
            fs::rename(path, free_path(parent, &name))
        },
    )?;
    keep_out_of_git(&snapshot.project_root);
    Ok(aside)
}

/// A folder kept for the person is not part of their work: Git does not list
/// it, commit it, or clean it away. Best effort, as it is only a convenience.
fn keep_out_of_git(project_root: &Path) {
    let exclude = project_root.join(".git").join("info").join("exclude");
    let line = format!("/{OWN_DIR_PREFIX}*/");
    let mut text = match fs::read_to_string(&exclude) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        // The person's own rules are never written over.
        Err(_) => return,
    };
    if !project_root.join(".git").is_dir() || text.lines().any(|existing| existing == line) {
        return;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    if let Err(error) = exclude
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&exclude, text))
    {
        tracing::debug!(target: "gwt::migration", %error, "the kept folder shows as untracked");
    }
}

fn put_back(
    snapshot: &BackupSnapshot,
    clear: impl Fn(&Path) -> io::Result<()>,
    clear_external: impl Fn(&Path) -> io::Result<()>,
) -> Result<(), BackupError> {
    // Step 1: clear project_root of everything but gwt's own folders.
    for entry in fs::read_dir(&snapshot.project_root)? {
        let entry = entry?;
        if !is_own_entry(&entry.file_name()) {
            clear(&entry.path())?;
        }
    }

    // Step 2: copy backup contents back to project root.
    copy_dir_contents(&snapshot.backup_dir, &snapshot.project_root, |name| {
        name == EXTERNAL_BACKUPS_DIR_NAME || name == META_DIR_NAME
    })?;

    for external in &snapshot.external_roots {
        clear_external(&external.original_path)?;
        if let Some(parent) = external.original_path.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_dir_contents(&external.backup_path, &external.original_path, |_| false)?;
    }

    Ok(())
}

/// Move the backup out of the way, with all that is in it. Returns where it is.
pub fn keep_aside(project_root: &Path) -> Result<PathBuf, BackupError> {
    let aside = free_path(project_root, &format!("{OWN_DIR_PREFIX}set-aside"));
    fs::rename(project_root.join(BACKUP_DIR_NAME), &aside)?;
    keep_out_of_git(project_root);
    Ok(aside)
}

/// Delete a backup snapshot, once the project is whole without it. It gets
/// another name first, so that a half deleted one never reads as a backup.
pub fn discard(snapshot: BackupSnapshot) -> Result<(), BackupError> {
    if snapshot.backup_dir.exists() {
        let trash = free_path(&snapshot.project_root, &format!("{OWN_DIR_PREFIX}finished"));
        fs::rename(&snapshot.backup_dir, &trash)?;
        fs::remove_dir_all(&trash)?;
    }
    Ok(())
}

/// Recursively copy the contents of `src` into `dst`, skipping any top-level
/// entry that `excluded` names.
fn copy_dir_contents(
    src: &Path,
    dst: &Path,
    excluded: impl Fn(&std::ffi::OsStr) -> bool,
) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if excluded(&name) {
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
