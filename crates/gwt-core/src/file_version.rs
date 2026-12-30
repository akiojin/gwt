//! Which version of a file was read, so an unchanged one is not parsed again.

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

/// Files that gwt keeps are replaced by rename. On Unix the inode and the change
/// time also tell apart a rewrite that keeps the length and the modification
/// time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVersion {
    modified: SystemTime,
    len: u64,
    #[cfg(unix)]
    version: (u64, u64, i64, i64),
}

/// What was read from a few files, each as long as its version stays. For
/// settings that are asked for many times a second and written once a day.
pub struct KeptReads<T>(Mutex<Vec<(PathBuf, FileVersion, T)>>);

impl<T: Clone> KeptReads<T> {
    /// More files than this are read each time anew.
    const FILES: usize = 16;

    pub const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    /// What `read` made of the file at `path`, now or before. An error is not
    /// kept.
    pub fn get<E>(&self, path: &Path, read: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let kept = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Before reading, so that a write in between makes it another version.
        let version = FileVersion::read(path);
        if let Some(version) = &version {
            let kept = kept();
            let known = kept.iter().find(|(known, _, _)| known == path);
            if let Some((_, _, value)) = known.filter(|(_, known, _)| known == version) {
                return Ok(value.clone());
            }
        }
        let value = read()?;
        let mut kept = kept();
        kept.retain(|(known, _, _)| known != path);
        if let Some(version) = version.filter(FileVersion::is_settled) {
            if kept.len() >= Self::FILES {
                kept.remove(0);
            }
            kept.push((path.to_path_buf(), version, value.clone()));
        }
        Ok(value)
    }
}

impl<T: Clone> Default for KeptReads<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl FileVersion {
    /// How long after a write the same version could still be written again.
    /// Unix keeps the change time to a few milliseconds or better.
    #[cfg(unix)]
    const SETTLES_AFTER: Duration = Duration::from_millis(100);
    #[cfg(not(unix))]
    const SETTLES_AFTER: Duration = Duration::from_secs(2);

    /// `None` when the file cannot be looked at.
    pub fn read(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            modified: metadata.modified().ok()?,
            len: metadata.len(),
            #[cfg(unix)]
            version: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }

    /// Whether what is read under this version may be kept. Look before reading
    /// the file, and ask this of that look.
    pub fn is_settled(&self) -> bool {
        self.modified
            .elapsed()
            .is_ok_and(|age| age >= Self::SETTLES_AFTER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_read_is_made_again_for_every_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings");
        let kept = KeptReads::new();
        let reads = std::cell::Cell::new(0);
        let read = || {
            let before = reads.get();
            let text = kept.get(&path, || {
                reads.set(reads.get() + 1);
                std::fs::read_to_string(&path)
            });
            (text.ok(), reads.get() - before)
        };
        let write = |text: &str, age: u64| {
            std::fs::write(&path, text).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age))
                .unwrap();
        };
        assert_eq!(read(), (None, 1), "no file");
        write("one", 60);
        assert_eq!(read(), (Some("one".into()), 1));
        assert_eq!(read(), (Some("one".into()), 0));
        write("two", 50);
        assert_eq!(read(), (Some("two".into()), 1));
        // It may be written again under the same time.
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        assert_eq!(read().1, 1);
        assert_eq!(read().1, 1);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read(), (None, 1));
    }
}
