//! The records of the resident process on disk
//! (spec `records-foundation`, Issue #9051).
//!
//! A [`Store`] is one directory. Every change is appended to a log and is on
//! disk before [`Store::append`] returns. From time to time the owner hands in
//! its whole state as a snapshot, so that opening reads the snapshot and the
//! few records after it, never the whole history.
//!
//! Records and states are the owner's own text, for example JSON on one line.
//!
//! There is no lock here: a store has one owner, the storage thread of its
//! lane, in the only process that may touch the directory.

#![forbid(unsafe_code)]

mod files;
mod store;

pub use store::{Opened, Repair, Settings, Store};

use std::path::PathBuf;

/// Why a store could not be opened. No record was changed.
#[derive(Debug)]
pub enum OpenError {
    /// A newer gwt wrote this. Reading on could lose what it added.
    Newer {
        file: PathBuf,
    },
    /// Something that had been saved cannot be read any more.
    Damaged {
        file: PathBuf,
        what: String,
    },
    Io(std::io::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Newer { file } => {
                write!(f, "{} was written by a newer version", file.display())
            }
            Self::Damaged { file, what } => write!(f, "{} is damaged: {what}", file.display()),
            Self::Io(error) => write!(f, "could not read the records: {error}"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for OpenError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
