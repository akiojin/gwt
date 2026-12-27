//! Which version of a file was read, so an unchanged one is not parsed again.

use std::{
    path::Path,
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
