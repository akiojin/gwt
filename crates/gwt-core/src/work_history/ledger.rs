//! Which source holds which event of the corpus.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    corpus::{CorpusStamp, EntryId},
    local_log::LocalLogIndex,
};
use crate::error::{GwtError, Result};

const MAGIC: &[u8] = b"gwt-work-history-v1\0";
const WORD: usize = u64::BITS as usize;

/// A set of corpus entries, one bit each.
#[derive(Debug, Clone, Default)]
pub struct EntrySet(Vec<u64>);

impl PartialEq for EntrySet {
    fn eq(&self, other: &Self) -> bool {
        self.trimmed() == other.trimmed()
    }
}

impl Eq for EntrySet {}

impl EntrySet {
    /// The entries before `end`.
    pub(super) fn first(end: EntryId) -> Self {
        let mut words = vec![u64::MAX; end as usize / WORD];
        if !(end as usize).is_multiple_of(WORD) {
            words.push((1 << (end as usize % WORD)) - 1);
        }
        Self(words)
    }

    pub fn insert(&mut self, id: EntryId) {
        let (word, bit) = (id as usize / WORD, id as usize % WORD);
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1 << bit;
    }

    pub fn contains(&self, id: EntryId) -> bool {
        self.0
            .get(id as usize / WORD)
            .is_some_and(|word| word & (1 << (id as usize % WORD)) != 0)
    }

    pub fn union(&mut self, other: &Self) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        for (word, added) in self.0.iter_mut().zip(&other.0) {
            *word |= added;
        }
    }

    /// The entries of `self` that `other` lacks.
    pub fn difference(&self, other: &Self) -> Self {
        Self(
            self.0
                .iter()
                .enumerate()
                .map(|(index, word)| word & !other.0.get(index).copied().unwrap_or(0))
                .collect(),
        )
    }

    pub fn iter(&self) -> impl Iterator<Item = EntryId> + '_ {
        self.0.iter().enumerate().flat_map(|(index, word)| {
            let mut word = *word;
            std::iter::from_fn(move || {
                (word != 0).then(|| {
                    let bit = word.trailing_zeros();
                    word &= word - 1;
                    (index * WORD) as EntryId + bit
                })
            })
        })
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|word| *word == 0)
    }

    /// The words in which `self` is not `base`, by position.
    fn changes_from<'a>(&'a self, base: &'a Self) -> impl Iterator<Item = (u32, u64)> + 'a {
        let word = |set: &Self, index: usize| set.0.get(index).copied().unwrap_or(0);
        (0..self.0.len().max(base.0.len())).filter_map(move |index| {
            let own = word(self, index);
            (own != word(base, index)).then_some((index as u32, own))
        })
    }

    fn trimmed(&self) -> &[u64] {
        let used = self.0.iter().rposition(|word| *word != 0);
        &self.0[..used.map_or(0, |index| index + 1)]
    }
}

impl FromIterator<EntryId> for EntrySet {
    fn from_iter<I: IntoIterator<Item = EntryId>>(ids: I) -> Self {
        let mut set = Self::default();
        for id in ids {
            set.insert(id);
        }
        set
    }
}

/// Where a source reads its events: the branch it is on and, for a worktree,
/// the directory a portable event's "." means there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePlace {
    pub branch: Option<String>,
    pub root: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) revision: String,
    pub(super) place: SourcePlace,
    pub(super) held: EntrySet,
}

#[derive(Default)]
pub(super) struct Ledger {
    pub(super) corpus: CorpusStamp,
    /// Digest of the file that names the entries of content already read.
    pub(super) contents: String,
    pub(super) sources: BTreeMap<String, Source>,
    pub(super) local_log: LocalLogIndex,
    /// Content that held something `rejected_by` could not read.
    pub(super) rejected: BTreeSet<String>,
    pub(super) rejected_by: String,
    /// Fold rules the projection was last completely built with.
    pub(super) fold_version: Option<String>,
    /// The complete engine's own state, as last seen.
    pub(super) complete_engine: String,
}

/// Entries per content already read: a git blob id or a content hash.
#[derive(Default)]
pub(super) struct Contents(pub(super) HashMap<String, Vec<EntryId>>);

impl Contents {
    /// Empty unless the file is the one the ledger was written with: ids of
    /// another corpus would name other events. Content is then read again.
    pub(super) fn load(path: &Path, digest: &str) -> Self {
        fs::read(path)
            .ok()
            .filter(|bytes| format!("{:x}", Sha256::digest(bytes)) == digest)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .map(Self)
            .unwrap_or_default()
    }

    /// The digest to load it with, and the bytes written.
    pub(super) fn save(&self, path: &Path) -> Result<(String, u64)> {
        let bytes = serde_json::to_vec(&self.0)
            .map_err(|error| GwtError::Other(format!("work history contents: {error}")))?;
        crate::atomic_file::write_atomic(path, &bytes)?;
        Ok((format!("{:x}", Sha256::digest(&bytes)), bytes.len() as u64))
    }
}

#[derive(Serialize, Deserialize)]
struct Header<Log> {
    corpus: CorpusStamp,
    #[serde(default)]
    contents: String,
    sources: Vec<SourceHeader>,
    local_log: Log,
    #[serde(default)]
    rejected: BTreeSet<String>,
    #[serde(default)]
    rejected_by: String,
    #[serde(default)]
    fold_version: Option<String>,
    #[serde(default)]
    complete_engine: String,
}

#[derive(Serialize, Deserialize)]
struct SourceHeader {
    name: String,
    revision: String,
    place: SourcePlace,
    /// Words that differ from the source before it. Branches hold nearly
    /// the same events, so most of a set is its neighbour's.
    changes: usize,
}

/// A changed word and its position.
const CHANGE_BYTES: usize = 12;

impl Ledger {
    /// `None`: missing or damaged. The caller starts from the sources again.
    pub(super) fn load(path: &Path) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        let (checksum, body) = bytes.strip_prefix(MAGIC)?.split_at_checked(32)?;
        if Sha256::digest(body).as_slice() != checksum {
            return None;
        }
        let (len, rest) = body.split_at_checked(8)?;
        let len = usize::try_from(u64::from_le_bytes(len.try_into().ok()?)).ok()?;
        let (header, mut changes) = rest.split_at_checked(len)?;
        let header: Header<LocalLogIndex> = serde_json::from_slice(header).ok()?;
        let entries = header.corpus.entries as EntryId;
        let mut sources = BTreeMap::new();
        let mut held = EntrySet::default();
        for source in header.sources {
            let (own, rest) =
                changes.split_at_checked(source.changes.checked_mul(CHANGE_BYTES)?)?;
            changes = rest;
            for change in own.as_chunks::<CHANGE_BYTES>().0 {
                let (index, word) = change.split_at(4);
                let index = u32::from_le_bytes(index.try_into().ok()?) as usize;
                if index >= (entries as usize).div_ceil(WORD) {
                    return None;
                }
                if held.0.len() <= index {
                    held.0.resize(index + 1, 0);
                }
                held.0[index] = u64::from_le_bytes(word.try_into().ok()?);
            }
            if held.iter().last().is_some_and(|last| last >= entries) {
                return None;
            }
            sources.insert(
                source.name,
                Source {
                    revision: source.revision,
                    place: source.place,
                    held: held.clone(),
                },
            );
        }
        changes.is_empty().then_some(Self {
            corpus: header.corpus,
            contents: header.contents,
            sources,
            local_log: header.local_log,
            rejected: header.rejected,
            rejected_by: header.rejected_by,
            fold_version: header.fold_version,
            complete_engine: header.complete_engine,
        })
    }

    pub(super) fn save(&self, path: &Path) -> Result<u64> {
        let mut changes = Vec::new();
        let empty = EntrySet::default();
        let mut before = &empty;
        let mut sources = Vec::with_capacity(self.sources.len());
        for (name, source) in &self.sources {
            let start = changes.len();
            for (index, word) in source.held.changes_from(before) {
                changes.extend(index.to_le_bytes());
                changes.extend(word.to_le_bytes());
            }
            before = &source.held;
            sources.push(SourceHeader {
                name: name.clone(),
                revision: source.revision.clone(),
                place: source.place.clone(),
                changes: (changes.len() - start) / CHANGE_BYTES,
            });
        }
        let header = serde_json::to_vec(&Header {
            corpus: self.corpus.clone(),
            contents: self.contents.clone(),
            sources,
            local_log: &self.local_log,
            rejected: self.rejected.clone(),
            rejected_by: self.rejected_by.clone(),
            fold_version: self.fold_version.clone(),
            complete_engine: self.complete_engine.clone(),
        })
        .map_err(|error| GwtError::Other(format!("work history ledger: {error}")))?;
        let mut bytes = Vec::from(MAGIC);
        let checksum = bytes.len();
        bytes.resize(checksum + 32, 0);
        bytes.extend((header.len() as u64).to_le_bytes());
        bytes.extend(header);
        bytes.extend(changes);
        let digest = Sha256::digest(&bytes[checksum + 32..]);
        bytes[checksum..checksum + 32].copy_from_slice(&digest);
        crate::atomic_file::write_atomic(path, &bytes)?;
        Ok(bytes.len() as u64)
    }
}
