//! Pre-flight checks before a migration starts (Phase 3 of the build plan).
//!
//! - disk space (project size × 2 must be available)
//! - locked worktrees
//! - write permission on the project root

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use fs2::available_space;

use crate::process::hidden_command;

#[derive(Debug)]
pub enum ValidationError {
    NotNormalGitDirectory(PathBuf),
    InsufficientDiskSpace { required: u64, available: u64 },
    LockedWorktrees(Vec<PathBuf>),
    WritePermissionDenied(PathBuf),
    Io(std::io::Error),
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotNormalGitDirectory(path) => write!(
                f,
                "not a normal Git repository with a .git directory: {}",
                path.display()
            ),
            Self::InsufficientDiskSpace {
                required,
                available,
            } => write!(
                f,
                "insufficient disk space: required {required} bytes, available {available} bytes"
            ),
            Self::LockedWorktrees(paths) => write!(f, "locked worktrees: {paths:?}"),
            Self::WritePermissionDenied(path) => {
                write!(f, "write permission denied: {}", path.display())
            }
            Self::Io(e) => write!(f, "validator io error: {e}"),
        }
    }
}

impl std::error::Error for ValidationError {}

impl From<std::io::Error> for ValidationError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Pure decision rule used by [`check_disk_space`]: succeed when at least
/// `required` bytes are available.
pub fn evaluate_disk_space(required: u64, available: u64) -> Result<(), ValidationError> {
    if available >= required {
        Ok(())
    } else {
        Err(ValidationError::InsufficientDiskSpace {
            required,
            available,
        })
    }
}

/// Run an IO-backed disk-space check for the given `project_root`. The
/// migration writes a full backup before mutating the layout, so we require
/// `directory_size × 2` bytes of headroom.
pub fn check_disk_space(project_root: &Path) -> Result<(), ValidationError> {
    let required = required_disk_space(project_root)?;
    let available = available_space(project_root).map_err(ValidationError::Io)?;
    evaluate_disk_space(required, available)
}

/// Free space a migration of `project_root` needs before it starts.
pub fn required_disk_space(project_root: &Path) -> Result<u64, ValidationError> {
    Ok(directory_size(project_root)?.saturating_mul(2))
}

/// Compute the total bytes consumed by `path`, walking subdirectories.
/// Symlinks are not followed.
fn directory_size(path: &Path) -> Result<u64, ValidationError> {
    let mut discovered = Vec::new();
    // The root is the caller's input: if it is missing, that is a real error.
    let root = measure_entry(path, &mut discovered)?;
    Ok(root.saturating_add(drain_discovered(&mut discovered)?))
}

/// Measure every path `read_dir` handed us, skipping the ones that are already
/// gone. The project root is a live repository, so a transient child (a Git
/// lock file, a temporary object) can disappear between being listed and being
/// stat-ed. A vanished entry occupies no space, so skipping it is the correct
/// answer rather than a reason to abort the migration.
fn drain_discovered(discovered: &mut Vec<PathBuf>) -> Result<u64, ValidationError> {
    let mut total: u64 = 0;
    while let Some(current) = discovered.pop() {
        match measure_entry(&current, discovered) {
            Ok(bytes) => total = total.saturating_add(bytes),
            Err(ValidationError::Io(error)) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(total)
}

/// Measure a single entry, pushing a directory's children onto `discovered`.
/// Symlinks contribute nothing and are not followed.
fn measure_entry(path: &Path, discovered: &mut Vec<PathBuf>) -> Result<u64, ValidationError> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(0);
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            discovered.push(entry?.path());
        }
        return Ok(0);
    }
    if metadata.is_file() {
        return Ok(metadata.len());
    }
    Ok(0)
}

/// Detect any worktrees marked as locked under the given project. Locked
/// worktrees prevent migration because we cannot move their on-disk path.
pub fn check_locked_worktrees(project_root: &Path) -> Result<(), ValidationError> {
    let output = hidden_command("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(project_root)
        .output()
        .map_err(ValidationError::Io)?;

    if !output.status.success() {
        // Not a git repository or `git` failed: treat as no locked worktrees.
        return Ok(());
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut locked = Vec::new();
    let mut current_path: Option<PathBuf> = None;

    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            current_path = Some(PathBuf::from(rest.trim()));
        } else if line.starts_with("locked") {
            if let Some(p) = current_path.clone() {
                locked.push(p);
            }
        } else if line.is_empty() {
            current_path = None;
        }
    }

    if locked.is_empty() {
        Ok(())
    } else {
        Err(ValidationError::LockedWorktrees(locked))
    }
}

/// Confirm the migration can write into `project_root` by creating a probe
/// file. The probe is removed before returning.
pub fn check_write_permission(project_root: &Path) -> Result<(), ValidationError> {
    let probe = project_root.join(".gwt-migration-probe");
    match fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&probe)
    {
        Ok(_) => {
            // Best-effort cleanup; ignore unlink errors so a transient probe is
            // never the reason a migration fails.
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(
            ValidationError::WritePermissionDenied(project_root.to_path_buf()),
        ),
        Err(e) => Err(ValidationError::Io(e)),
    }
}

/// Confirm the migration root is a Normal Git repository with a real `.git/`
/// directory. Linked worktrees use a `.git` marker file and are already part of
/// a bare/worktree layout, so migrating them as Normal Git would be destructive.
pub fn check_normal_git_directory(project_root: &Path) -> Result<(), ValidationError> {
    if project_root.join(".git").is_dir() {
        Ok(())
    } else {
        Err(ValidationError::NotNormalGitDirectory(
            project_root.to_path_buf(),
        ))
    }
}

/// Run all pre-flight checks against `project_root`. Short-circuits on the
/// first failure.
pub fn validate(project_root: &Path) -> Result<(), ValidationError> {
    check_normal_git_directory(project_root)?;
    check_write_permission(project_root)?;
    check_disk_space(project_root)?;
    check_locked_worktrees(project_root)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{directory_size, drain_discovered, ValidationError};
    use std::fs;

    #[test]
    fn drain_discovered_skips_entries_removed_after_they_were_listed() {
        let root = tempfile::tempdir().expect("tempdir");
        let vanished = root.path().join("index.lock");
        let stable = root.path().join("HEAD");
        fs::write(&vanished, "transient").expect("write transient entry");
        fs::write(&stable, "ref: refs/heads/master").expect("write stable entry");

        // `read_dir` already handed both paths to the walk; only one of them
        // survives until it is stat-ed.
        let mut discovered = vec![stable.clone(), vanished.clone()];
        fs::remove_file(&vanished).expect("remove entry after it was listed");

        let total = drain_discovered(&mut discovered)
            .expect("a listed entry may disappear before it is measured");

        assert_eq!(
            total,
            fs::metadata(&stable).expect("stat stable entry").len(),
            "only the surviving entry contributes to the measured size"
        );
    }

    #[test]
    fn directory_size_propagates_not_found_for_a_missing_root() {
        let root = tempfile::tempdir().expect("tempdir");

        let error = directory_size(&root.path().join("missing"))
            .expect_err("a missing root must remain an error");

        assert!(
            matches!(&error, ValidationError::Io(io) if io.kind() == std::io::ErrorKind::NotFound),
            "expected an Io(NotFound) error, got {error:?}"
        );
    }
}
