//! How far a layout change got, written next to its backup.
//!
//! A run that gwt did not live to finish leaves the project's files half
//! moved. The journal says so to the next start, and holds what is needed to
//! put everything back (SPEC-1934 US-6, FR-065).

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::backup::{self, BackupSnapshot, ExternalBackupSnapshot, BACKUP_DIR_NAME};

/// Holds gwt's own notes inside the backup, apart from the project's files.
pub(super) const META_DIR_NAME: &str = ".gwt-migration";
const JOURNAL_FILE_NAME: &str = "journal.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalStage {
    /// The backup is being written. Nothing in the project has changed.
    Copying,
    /// The backup is complete, and the project is being changed.
    Changing,
    /// The backup is being put back.
    Restoring,
    /// The change is complete, and only the backup is left.
    Done,
}

#[derive(Debug, Serialize, Deserialize)]
struct Journal {
    stage: JournalStage,
    #[serde(default)]
    external_roots: Vec<ExternalRoot>,
    #[serde(default)]
    pre_normalize_fetch_refspec: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ExternalRoot {
    original_path: PathBuf,
    /// The name of the copy inside the backup.
    copy: PathBuf,
}

/// What an earlier change left in a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leftover {
    /// Nothing that matters: no backup, or one whose project is whole.
    None,
    /// The change stopped half way, and the backup can be put back.
    Interrupted(BackupSnapshot),
    /// The change stopped half way, and gwt cannot tell how to put it back.
    ByHand(PathBuf),
}

/// Write down how far the change got.
pub fn record(snapshot: &BackupSnapshot, stage: JournalStage) -> io::Result<()> {
    let journal = Journal {
        stage,
        external_roots: snapshot
            .external_roots
            .iter()
            .map(|external| ExternalRoot {
                original_path: external.original_path.clone(),
                copy: external
                    .backup_path
                    .strip_prefix(&snapshot.backup_dir)
                    .unwrap_or(&external.backup_path)
                    .to_path_buf(),
            })
            .collect(),
        pre_normalize_fetch_refspec: snapshot.pre_normalize_fetch_refspec.clone(),
    };
    let dir = snapshot.backup_dir.join(META_DIR_NAME);
    fs::create_dir_all(&dir)?;
    let written = dir.join(format!("{JOURNAL_FILE_NAME}.new"));
    let file = fs::File::create(&written)?;
    serde_json::to_writer(&file, &journal)?;
    file.sync_all()?;
    drop(file);
    fs::rename(written, dir.join(JOURNAL_FILE_NAME))
}

/// Whether an earlier change of `project_root` stopped half way.
pub fn leftover(project_root: &Path) -> Leftover {
    let backup_dir = project_root.join(BACKUP_DIR_NAME);
    if !backup_dir.is_dir() {
        return Leftover::None;
    }
    let snapshot = BackupSnapshot {
        project_root: project_root.to_path_buf(),
        backup_dir: backup_dir.clone(),
        external_roots: Vec::new(),
        pre_normalize_fetch_refspec: None,
    };
    let journal = match fs::read(backup_dir.join(META_DIR_NAME).join(JOURNAL_FILE_NAME)) {
        Ok(bytes) => serde_json::from_slice::<Journal>(&bytes).ok(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return before_the_journal(project_root, snapshot)
        }
        Err(_) => None,
    };
    let Some(journal) = journal else {
        return Leftover::ByHand(backup_dir);
    };
    match journal.stage {
        JournalStage::Copying | JournalStage::Done => Leftover::None,
        JournalStage::Changing | JournalStage::Restoring => Leftover::Interrupted(BackupSnapshot {
            external_roots: journal
                .external_roots
                .into_iter()
                .map(|external| ExternalBackupSnapshot {
                    original_path: external.original_path,
                    backup_path: backup_dir.join(external.copy),
                })
                .collect(),
            pre_normalize_fetch_refspec: journal.pre_normalize_fetch_refspec,
            ..snapshot
        }),
    }
}

/// A backup of a version that kept no journal. The first thing such a run
/// makes after a complete backup is the bare repository, and putting the
/// backup back removes it again.
fn before_the_journal(project_root: &Path, snapshot: BackupSnapshot) -> Leftover {
    let changed = fs::read_dir(project_root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            path.extension().is_some_and(|extension| extension == "git")
                && path.join("HEAD").is_file()
                && path.join("objects").is_dir()
                && fs::symlink_metadata(snapshot.backup_dir.join(entry.file_name())).is_err()
        });
    if !changed {
        Leftover::None
    } else if snapshot
        .backup_dir
        .join(backup::EXTERNAL_BACKUPS_DIR_NAME)
        .is_dir()
        || !snapshot.backup_dir.join(".git").is_dir()
    {
        Leftover::ByHand(snapshot.backup_dir)
    } else {
        Leftover::Interrupted(snapshot)
    }
}
