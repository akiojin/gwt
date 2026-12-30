//! Local cache for Issue snapshots (SPEC-12 FR-020〜FR-023).
//!
//! The cache is the source of truth for every UI consumer. All reads pass
//! through this layer without touching the network; writes happen only from
//! [`crate::client::IssueClient`] operations that explicitly flow through
//! `pull`-like commands.
//!
//! Filesystem layout (rooted at a configurable directory, typically
//! `~/.gwt/cache/issues/<repo-hash>/`):
//!
//! ```text
//! <root>/
//! └── <issue_number>/
//!     ├── body.md                  # verbatim Issue body
//!     ├── meta.json                # serialized CacheMeta
//!     ├── issue-validation.json    # full-snapshot validation receipt
//!     ├── sections/
//!     │   ├── spec.md              # parsed section content (no markers)
//!     │   ├── tasks.md
//!     │   └── plan.md              # body-inline or assembled from comments
//!     └── comments/
//!         └── <comment_id>.md      # verbatim comment body
//! ```
//!
//! All writes use a tmp-then-rename pattern so concurrent readers never see a
//! half-written file. Directories are created on demand.

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::SystemTime,
};

use fs2::FileExt;
use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use time::{macros::format_description, OffsetDateTime};
use uuid::Uuid;

use crate::{
    body::{ParseError, SpecBody, SpecMeta},
    client::{
        CommentId, CommentOrigin, CommentSnapshot, IssueNumber, IssueSnapshot, IssueState,
        UpdatedAt,
    },
    sections::SectionName,
};

pub const ISSUE_VALIDATION_RECEIPT_FILE: &str = "issue-validation.json";
const ISSUE_VALIDATION_RECEIPT_VERSION: u32 = 1;
const SUMMARY_GENERATION_FILE: &str = ".summary-generation";
const SUMMARY_CACHE_ROOT_LIMIT: usize = 8;

fn validation_timestamp(now: OffsetDateTime) -> String {
    now.format(format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:9]Z"
    ))
    .expect("all UTC datetime components are available")
}

#[cfg(test)]
#[test]
fn validation_receipt_timestamp_keeps_nine_fractional_digits() {
    assert_eq!(
        validation_timestamp(time::macros::datetime!(2026-11-18 12:34:56.012 UTC)),
        "2026-11-18T12:34:56.012000000Z"
    );
}

/// Errors reported by cache operations.
#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("body parse error: {0}")]
    Parse(#[from] ParseError),
}

/// Serialized metadata stored alongside an Issue body in the cache.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheMeta {
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    pub title: String,
    pub labels: Vec<String>,
    pub state: String,
    pub updated_at: String,
    pub comment_ids: Vec<u64>,
    /// Author and creation time by comment id. A comment cached before gwt
    /// kept them has no entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub comment_origins: BTreeMap<u64, CommentOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    /// Only the note of a closed Issue is left here (SPEC
    /// semantic-search-infrastructure FR-448): what the list needs, without the
    /// text and the comments. A reader of the whole Issue gets nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub released: bool,
}

impl CacheMeta {
    fn from_snapshot(snapshot: &IssueSnapshot, generation: String, released: bool) -> Self {
        CacheMeta {
            number: snapshot.number.0,
            author_login: snapshot.author_login.clone(),
            title: snapshot.title.clone(),
            labels: snapshot.labels.clone(),
            state: match snapshot.state {
                IssueState::Open => "open".to_string(),
                IssueState::Closed => "closed".to_string(),
            },
            updated_at: snapshot.updated_at.0.clone(),
            comment_ids: snapshot.comments.iter().map(|c| c.id.0).collect(),
            comment_origins: snapshot
                .comments
                .iter()
                .filter_map(|c| Some((c.id.0, c.origin.clone()?)))
                .collect(),
            generation: Some(generation),
            released,
        }
    }
}

/// A loaded cache entry: the server snapshot plus a parsed [`SpecBody`] view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub snapshot: IssueSnapshot,
    pub spec_body: SpecBody,
    /// Set when the body carries a gwt-spec header but the SPEC structure
    /// cannot be parsed. `spec_body` is then empty and must not drive a
    /// section write (Issue #4392).
    pub spec_parse_error: Option<String>,
}

impl CacheEntry {
    /// The view of a snapshot, whether it was read from the cache or from
    /// GitHub.
    pub fn from_snapshot(snapshot: IssueSnapshot) -> Self {
        let parsed_comments: Vec<crate::body::Comment> = snapshot
            .comments
            .iter()
            .map(|c| crate::body::Comment {
                id: c.id.0,
                body: c.body.clone(),
            })
            .collect();
        // Plain Issue (no `<!-- gwt-spec id=... -->` header at all) and a
        // body whose SPEC structure cannot be parsed (malformed sections
        // index, missing referenced comment, a header quoted in prose) both
        // surface with an empty SpecBody. The malformed case also carries
        // the parse error: hiding it made every validated read fail forever
        // (Issue #4392), and `SpecOps::write_section` refuses it so the empty
        // section map never rewrites the index and orphans comment content.
        let (spec_body, spec_parse_error) = match SpecBody::parse(&snapshot.body, &parsed_comments)
        {
            Ok(spec_body) => (spec_body, None),
            Err(error) => {
                let spec_parse_error = match error {
                    ParseError::MissingHeader => None,
                    error => Some(error.to_string()),
                };
                let empty = SpecBody {
                    meta: SpecMeta {
                        id: snapshot.number.0.to_string(),
                        version: 1,
                    },
                    sections_index: crate::body::SectionsIndex::default(),
                    sections: std::collections::BTreeMap::new(),
                };
                (empty, spec_parse_error)
            }
        };
        Self {
            snapshot,
            spec_body,
            spec_parse_error,
        }
    }
}

/// Issue fields needed by lists, without comment hydration or SPEC parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueSummary {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub state: IssueState,
    pub updated_at: String,
    /// `body` is not the text of the Issue but what gwt noted from it when the
    /// closed Issue left the cache.
    pub released: bool,
}

impl From<&IssueSnapshot> for IssueSummary {
    fn from(snapshot: &IssueSnapshot) -> Self {
        Self {
            number: snapshot.number.0,
            title: snapshot.title.clone(),
            body: snapshot.body.clone(),
            labels: snapshot.labels.clone(),
            state: snapshot.state,
            updated_at: snapshot.updated_at.0.clone(),
            released: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryFileStamp {
    modified: SystemTime,
    created: Option<SystemTime>,
    length: u64,
    /// Another file behind the name, even within one tick of the clock.
    #[cfg(unix)]
    inode: u64,
}

impl SummaryFileStamp {
    fn read(path: &Path) -> std::io::Result<Option<Self>> {
        match fs::metadata(path) {
            Ok(metadata) => Ok(Some(Self {
                modified: metadata.modified()?,
                created: metadata.created().ok(),
                length: metadata.len(),
                #[cfg(unix)]
                inode: std::os::unix::fs::MetadataExt::ino(&metadata),
            })),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// The files `Cache::load_summary` reads, without reading them. An equal
/// stamp means an equal summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueSummaryStamp {
    meta: SummaryFileStamp,
    body: SummaryFileStamp,
}

impl IssueSummaryStamp {
    fn read(directory: &Path) -> Option<Self> {
        Some(Self {
            meta: SummaryFileStamp::read(&directory.join("meta.json")).ok()??,
            body: SummaryFileStamp::read(&directory.join("body.md")).ok()??,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryCacheKey {
    root: SummaryFileStamp,
    generation: Option<SummaryFileStamp>,
}

struct SummaryCacheEntry {
    root: PathBuf,
    key: SummaryCacheKey,
    /// A writer of this process moved on, so the next reader makes a new pass.
    /// The rows stay until then: that pass keeps those that still stand.
    evicted: AtomicBool,
    scan: Mutex<Option<SummaryScan>>,
}

/// One pass over a root. The next pass takes from it every Issue whose files
/// still stand, so one changed Issue costs one read, not a read of them all.
#[derive(Clone)]
struct SummaryScan {
    rows: Arc<Vec<Arc<IssueSummary>>>,
    /// The stamp of each row, taken before its files were read.
    stamps: Arc<Vec<IssueSummaryStamp>>,
    /// No writer overlapped the pass, so its key vouches for all of it.
    settled: bool,
}

fn summary_cache() -> &'static Mutex<Vec<Arc<SummaryCacheEntry>>> {
    static CACHE: OnceLock<Mutex<Vec<Arc<SummaryCacheEntry>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// The most entries [`loaded_entries`] keeps before it starts over.
const LOADED_ENTRY_LIMIT: usize = 1024;

/// An entry as this process last loaded it, beside the files it was read from.
struct LoadedEntry {
    /// `meta.json` verbatim. Every cache writer publishes a new generation in
    /// it, and it names the comments that belong to the entry.
    meta: Vec<u8>,
    /// The body and every comment the load looked for, present or not, as
    /// they stood before they were read.
    payloads: Vec<(PathBuf, Option<SummaryFileStamp>)>,
    entry: CacheEntry,
}

impl LoadedEntry {
    fn stands(&self, meta: &[u8]) -> bool {
        self.meta == meta
            && self.payloads.iter().all(|(path, stamp)| {
                SummaryFileStamp::read(path).is_ok_and(|current| current == *stamp)
            })
    }
}

type LoadedEntries = std::collections::HashMap<(PathBuf, bool), Arc<LoadedEntry>>;

/// Loaded entries by Issue directory and comment scope (Issue #8121).
fn loaded_entries() -> &'static Mutex<LoadedEntries> {
    static LOADED: OnceLock<Mutex<LoadedEntries>> = OnceLock::new();
    LOADED.get_or_init(Mutex::default)
}

/// Proof that a complete Issue snapshot was validated against GitHub.
///
/// `generation` is opaque to callers. Internally it binds the receipt to the
/// exact persisted snapshot and adds a unique suffix so a reader can detect
/// both mixed-generation reads and ABA-style replacement races.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IssueValidationReceipt {
    pub version: u32,
    pub generation: String,
    pub validated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheGeneration(pub String);

/// Why a validation-receipt renewal did or did not publish a receipt.
///
/// Issue #4436 AC-4: the renewal used to answer with a bare `bool`, and every
/// caller reported `false` as "the cache changed under this read; retry". Only
/// one of the four ways it can decline is a concurrent cache writer. The other
/// three are properties of the persisted entry itself, so they never clear on a
/// retry — an operator trying to repair a broken Issue got the same "retry"
/// advice five times in a row while `meta.json` never moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationReceiptRenewal {
    /// A receipt now binds the caller's snapshot to the persisted entry.
    Renewed,
    /// Another cache writer replaced the Issue since the caller read it. This
    /// is the only outcome a retry can resolve.
    GenerationChanged,
    /// The caller held no generation, so there is nothing to bind a receipt to.
    GenerationMissing,
    /// The persisted entry could not be read back at all.
    EntryUnreadable,
    /// The persisted entry still carries the caller's generation but does not
    /// round-trip to the snapshot that was validated.
    SnapshotMismatch,
}

impl ValidationReceiptRenewal {
    /// Whether a receipt was published.
    #[must_use]
    pub fn renewed(self) -> bool {
        matches!(self, Self::Renewed)
    }

    /// Whether a concurrent cache writer explains the refusal. False for every
    /// outcome a retry cannot change.
    #[must_use]
    pub fn cache_changed(self) -> bool {
        matches!(self, Self::GenerationChanged)
    }

    /// The operator-facing reason, without any retry advice.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Renewed => "the validation receipt was published",
            Self::GenerationChanged => {
                "another cache writer replaced the snapshot during this read"
            }
            Self::GenerationMissing => "the read held no cache generation to bind a receipt to",
            Self::EntryUnreadable => "the persisted cache entry could not be read back",
            Self::SnapshotMismatch => {
                "the persisted cache entry does not match the validated snapshot"
            }
        }
    }

    /// The operation that recovers this state.
    ///
    /// Issue #4392 AC-4: [`Self::reason`] says what went wrong, which is not
    /// the same as saying what to do. An operator who reached an outcome a
    /// retry cannot clear was told only that a retry cannot clear it, and the
    /// Issue stayed unreadable. Empty for [`Self::Renewed`], which is not a
    /// refusal.
    #[must_use]
    pub fn remedy(self) -> &'static str {
        match self {
            Self::Renewed => "",
            Self::GenerationChanged => "retry the operation",
            Self::GenerationMissing | Self::EntryUnreadable | Self::SnapshotMismatch => {
                "run issue.cache.repair for this Issue to rewrite the cache entry and republish \
                 its receipt"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionedCacheEntry {
    pub entry: CacheEntry,
    pub generation: Option<CacheGeneration>,
}

/// Result of loading an Issue cache entry together with a stable validation
/// receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidatedCacheEntry {
    Missing { generation: Option<CacheGeneration> },
    Unvalidated(VersionedCacheEntry),
    Stale(VersionedCacheEntry),
    Fresh(VersionedCacheEntry),
}

const CLOSE_INTAKE_FILE: &str = "close-intake.jsonl";
const CLOSE_INTAKE_RETENTION: time::Duration = time::Duration::days(2);

/// One GitHub close this cache took in (Issue #7643).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseIntakeRecord {
    pub number: u64,
    /// When the close was written to the cache, RFC 3339 in UTC.
    pub ingested_at: String,
}

/// Root of the on-disk cache.
#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// Create a [`Cache`] rooted at the given directory. The directory is
    /// created lazily when the first write occurs.
    pub fn new(root: PathBuf) -> Self {
        Cache { root }
    }

    fn issue_dir(&self, number: IssueNumber) -> PathBuf {
        self.root.join(number.0.to_string())
    }

    /// Serialize host-local SPEC writers across processes. Kept separate from
    /// the cache lock because a remote transaction refreshes the cache itself.
    pub(crate) fn lock_spec_write(&self, number: IssueNumber) -> Result<fs::File, CacheError> {
        let directory = self.root.join(".locks");
        fs::create_dir_all(&directory)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(directory.join(format!("{}.spec-write.lock", number.0)))?;
        lock.lock_exclusive()?;
        Ok(lock)
    }

    pub fn validation_receipt_path(&self, number: IssueNumber) -> PathBuf {
        self.issue_dir(number).join(ISSUE_VALIDATION_RECEIPT_FILE)
    }

    pub fn invalidate_validation_receipt(&self, number: IssueNumber) -> Result<(), CacheError> {
        self.with_issue_lock(number, || {
            self.invalidate_validation_receipt_unlocked(number)
        })
    }

    fn invalidate_validation_receipt_unlocked(
        &self,
        number: IssueNumber,
    ) -> Result<(), CacheError> {
        match fs::remove_file(self.validation_receipt_path(number)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(CacheError::Io(error)),
        }
    }

    fn with_issue_lock<T>(
        &self,
        number: IssueNumber,
        action: impl FnOnce() -> Result<T, CacheError>,
    ) -> Result<T, CacheError> {
        let lock_dir = self.root.join(".locks");
        fs::create_dir_all(&lock_dir)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_dir.join(format!("{}.lock", number.0)))?;
        lock.lock_exclusive()?;
        let result = action();
        let unlock_result = FileExt::unlock(&lock).map_err(CacheError::Io);
        match (result, unlock_result) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    fn mutate_without_validation<T>(
        &self,
        number: IssueNumber,
        mutation: impl FnOnce() -> Result<T, CacheError>,
    ) -> Result<T, CacheError> {
        self.with_issue_lock(number, || {
            self.mutate_without_validation_unlocked(number, mutation)
        })
    }

    fn mutate_without_validation_unlocked<T>(
        &self,
        number: IssueNumber,
        mutation: impl FnOnce() -> Result<T, CacheError>,
    ) -> Result<T, CacheError> {
        self.invalidate_summaries()?;
        self.invalidate_validation_receipt_unlocked(number)?;
        let before = self.load_entry(number);
        let note_before = self.load_note(number);
        let result = mutation();
        let final_invalidation = self.invalidate_validation_receipt_unlocked(number);
        let summary_invalidation = self.invalidate_summaries();
        let after = self.load_entry(number);
        let unchanged = match (&before, &after) {
            (Some(before), Some(after)) => {
                persisted_snapshots_match(&before.snapshot, &after.snapshot)
            }
            (None, None) => note_before == self.load_note(number),
            _ => false,
        };
        // Publish after the mutation, including partial failures. Receipt and
        // per-Issue generation renewal alone do not invalidate list readers.
        if !unchanged || result.is_err() {
            write_atomic(
                &self.root.join("source-revision"),
                Uuid::new_v4().to_string().as_bytes(),
            )?;
        }
        match (result, final_invalidation.and(summary_invalidation)) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    /// O(1) source revision for list readers, shared across cache writers.
    /// Legacy caches start at the empty revision until their first mutation.
    pub fn revision(&self) -> Result<String, CacheError> {
        match fs::read_to_string(self.root.join("source-revision")) {
            Ok(revision) => Ok(revision),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error.into()),
        }
    }

    fn invalidate_summaries(&self) -> Result<(), CacheError> {
        summary_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|entry| entry.root == self.root)
            .for_each(|entry| entry.evicted.store(true, Ordering::SeqCst));
        // Every canonical writer publishes a new disk stamp, including edits
        // inside an existing issue directory that do not change root mtime.
        write_atomic_with_durability(
            &self.root.join(SUMMARY_GENERATION_FILE),
            Uuid::new_v4().to_string().as_bytes(),
            Durability::RenameOnly,
        )?;
        Ok(())
    }

    fn summary_cache_key(&self) -> Result<Option<SummaryCacheKey>, CacheError> {
        let Some(root) = SummaryFileStamp::read(&self.root)? else {
            return Ok(None);
        };
        Ok(Some(SummaryCacheKey {
            root,
            generation: SummaryFileStamp::read(&self.root.join(SUMMARY_GENERATION_FILE))?,
        }))
    }

    /// Load a cache entry only when one stable, content-bound validation
    /// receipt surrounds the read. Missing, malformed, future-dated, or
    /// snapshot-mismatched receipts fail closed.
    pub fn load_validated_entry(
        &self,
        number: IssueNumber,
        ttl: std::time::Duration,
    ) -> Result<ValidatedCacheEntry, CacheError> {
        self.with_issue_lock(number, || {
            let generation = self.current_generation_unlocked(number)?;
            let Some(entry) = self.load_entry(number) else {
                return Ok(ValidatedCacheEntry::Missing { generation });
            };
            let versioned = VersionedCacheEntry { entry, generation };
            let Ok(receipt_bytes) = fs::read(self.validation_receipt_path(number)) else {
                return Ok(ValidatedCacheEntry::Unvalidated(versioned));
            };
            let Ok(receipt) = serde_json::from_slice::<IssueValidationReceipt>(&receipt_bytes)
            else {
                return Ok(ValidatedCacheEntry::Unvalidated(versioned));
            };
            if receipt.version != ISSUE_VALIDATION_RECEIPT_VERSION
                || receipt
                    .generation
                    .split_once(':')
                    .filter(|(_, validation_generation)| !validation_generation.is_empty())
                    .map(|(cache_generation, _)| cache_generation)
                    != versioned.generation.as_ref().map(|value| value.0.as_str())
            {
                return Ok(ValidatedCacheEntry::Unvalidated(versioned));
            }
            let Some(validated_at) = UtcTimestamp::parse_rfc3339(&receipt.validated_at) else {
                return Ok(ValidatedCacheEntry::Unvalidated(versioned));
            };
            let age = UtcTimestamp::now().signed_duration_since(validated_at);
            // The old signed duration could represent up to i64::MAX milliseconds.
            if ttl > std::time::Duration::from_millis(i64::MAX as u64)
                || age.is_negative()
                || age >= ttl
            {
                Ok(ValidatedCacheEntry::Stale(versioned))
            } else {
                Ok(ValidatedCacheEntry::Fresh(versioned))
            }
        })
    }

    /// Renew the full-snapshot validation receipt only if the persisted cache
    /// still matches the snapshot that was just validated.
    pub fn renew_validation_receipt_if_current(
        &self,
        expected: &IssueSnapshot,
    ) -> Result<ValidationReceiptRenewal, CacheError> {
        self.with_issue_lock(expected.number, || {
            let generation = self.current_generation_unlocked(expected.number)?;
            self.renew_validation_receipt_unlocked(expected, generation.as_ref())
        })
    }

    pub fn renew_validation_receipt_if_generation(
        &self,
        expected: &IssueSnapshot,
        generation: Option<&CacheGeneration>,
    ) -> Result<ValidationReceiptRenewal, CacheError> {
        self.with_issue_lock(expected.number, || {
            self.renew_validation_receipt_unlocked(expected, generation)
        })
    }

    /// Commit a snapshot and publish its validation receipt under one lock.
    ///
    /// Issue #4392 AC-3: `write_snapshot` routes through the private
    /// `mutate_without_validation` helper, which deletes the receipt, so every
    /// writer that used it left the entry unproven. Without a primitive that
    /// does both, the only way to obtain a receipt was a full read path, and an
    /// entry that path refused could not be repaired at all.
    pub fn write_snapshot_with_receipt(
        &self,
        snapshot: &IssueSnapshot,
    ) -> Result<ValidationReceiptRenewal, CacheError> {
        self.with_issue_lock(snapshot.number, || {
            let generation = CacheGeneration(Uuid::new_v4().to_string());
            self.mutate_without_validation_unlocked(snapshot.number, || {
                self.write_snapshot_files_unlocked(snapshot, generation.clone(), false)
            })?;
            self.renew_validation_receipt_unlocked(snapshot, Some(&generation))
        })
    }

    fn renew_validation_receipt_unlocked(
        &self,
        expected: &IssueSnapshot,
        generation: Option<&CacheGeneration>,
    ) -> Result<ValidationReceiptRenewal, CacheError> {
        if self.current_generation_unlocked(expected.number)?.as_ref() != generation {
            return Ok(ValidationReceiptRenewal::GenerationChanged);
        }
        let Some(current) = self.load_entry(expected.number) else {
            return Ok(ValidationReceiptRenewal::EntryUnreadable);
        };
        if !persisted_snapshots_match(&current.snapshot, expected) {
            return Ok(ValidationReceiptRenewal::SnapshotMismatch);
        }
        let Some(generation) = generation else {
            return Ok(ValidationReceiptRenewal::GenerationMissing);
        };
        let receipt = IssueValidationReceipt {
            version: ISSUE_VALIDATION_RECEIPT_VERSION,
            generation: format!("{}:{}", generation.0, Uuid::new_v4()),
            validated_at: validation_timestamp(OffsetDateTime::now_utc()),
        };
        self.invalidate_validation_receipt_unlocked(expected.number)?;
        write_atomic(
            &self.validation_receipt_path(expected.number),
            &serde_json::to_vec_pretty(&receipt)?,
        )?;
        Ok(ValidationReceiptRenewal::Renewed)
    }

    pub fn current_generation(
        &self,
        number: IssueNumber,
    ) -> Result<Option<CacheGeneration>, CacheError> {
        self.with_issue_lock(number, || self.current_generation_unlocked(number))
    }

    fn current_generation_unlocked(
        &self,
        number: IssueNumber,
    ) -> Result<Option<CacheGeneration>, CacheError> {
        let meta_path = self.issue_dir(number).join("meta.json");
        let bytes = match fs::read(meta_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(CacheError::Io(error)),
        };
        let meta: CacheMeta = match serde_json::from_slice(&bytes) {
            Ok(meta) => meta,
            // A malformed metadata file cannot supply a trustworthy
            // generation. Treat it like a legacy/unvalidated entry so an
            // unconditional remote fetch can atomically self-repair it.
            Err(_) => return Ok(None),
        };
        Ok(meta.generation.map(CacheGeneration))
    }

    /// Write a full Issue snapshot to the cache atomically.
    ///
    /// After writing, the `sections/` and `comments/` directories are
    /// swept so that files belonging to sections or comments that no
    /// longer exist in `snapshot` are deleted. Without this sweep a
    /// SPEC would grow monotonically across edits even after sections
    /// were removed or re-routed from the body into comments (or vice
    /// versa), and stale reads from `read_section` would return
    /// content the Issue has already deleted.
    pub fn write_snapshot(&self, snapshot: &IssueSnapshot) -> Result<(), CacheError> {
        self.mutate_without_validation(snapshot.number, || {
            self.write_snapshot_files_unlocked(
                snapshot,
                CacheGeneration(Uuid::new_v4().to_string()),
                false,
            )
        })
    }

    /// Commit a remotely fetched snapshot only if no cache writer has changed
    /// the Issue since the caller inspected it.
    pub fn write_snapshot_if_generation(
        &self,
        snapshot: &IssueSnapshot,
        expected: Option<&CacheGeneration>,
    ) -> Result<Option<CacheGeneration>, CacheError> {
        self.write_files_if_generation(snapshot, expected, false)
    }

    /// Take the text and the comments of a closed Issue out of the cache and
    /// leave a note: number, title, labels, state, revision, and in `body` the
    /// few lines the caller still answers from. Readers that must tell a closed
    /// Issue from an unknown one keep their answer; `load_entry` finds nothing.
    /// The next full snapshot of the Issue replaces the note.
    pub fn release_closed_if_generation(
        &self,
        note: &IssueSnapshot,
        expected: Option<&CacheGeneration>,
    ) -> Result<Option<CacheGeneration>, CacheError> {
        if note.state != IssueState::Closed || !note.comments.is_empty() {
            return Err(CacheError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("issue #{} is not a closed note", note.number.0),
            )));
        }
        self.write_files_if_generation(note, expected, true)
    }

    fn write_files_if_generation(
        &self,
        snapshot: &IssueSnapshot,
        expected: Option<&CacheGeneration>,
        released: bool,
    ) -> Result<Option<CacheGeneration>, CacheError> {
        self.with_issue_lock(snapshot.number, || {
            if self.current_generation_unlocked(snapshot.number)?.as_ref() != expected {
                return Ok(None);
            }
            let committed_generation = CacheGeneration(Uuid::new_v4().to_string());
            self.mutate_without_validation_unlocked(snapshot.number, || {
                self.write_snapshot_files_unlocked(snapshot, committed_generation.clone(), released)
            })?;
            Ok(Some(committed_generation))
        })
    }

    fn write_snapshot_files_unlocked(
        &self,
        snapshot: &IssueSnapshot,
        generation: CacheGeneration,
        released: bool,
    ) -> Result<(), CacheError> {
        use std::collections::HashSet;

        let dir = self.issue_dir(snapshot.number);
        let sections_dir = dir.join("sections");
        let comments_dir = dir.join("comments");
        fs::create_dir_all(&sections_dir)?;
        fs::create_dir_all(&comments_dir)?;

        // Write body.md (tmp -> rename).
        write_snapshot_payload(&dir.join("body.md"), snapshot.body.as_bytes())?;

        // Collect the comment filenames that this snapshot asserts
        // should exist, write them, and then sweep any leftover
        // `comments/*.md` that isn't in the set.
        let mut desired_comments: HashSet<String> = HashSet::new();
        for comment in &snapshot.comments {
            let filename = format!("{}.md", comment.id.0);
            let path = comments_dir.join(&filename);
            write_snapshot_payload(&path, comment.body.as_bytes())?;
            desired_comments.insert(filename);
        }
        prune_unlisted_files(&comments_dir, &desired_comments)?;

        // Parse the body + comments into a SpecBody and write per-section files.
        let parsed_comments: Vec<crate::body::Comment> = snapshot
            .comments
            .iter()
            .map(|c| crate::body::Comment {
                id: c.id.0,
                body: c.body.clone(),
            })
            .collect();
        match SpecBody::parse(&snapshot.body, &parsed_comments) {
            Ok(spec_body) => {
                let mut desired_sections: HashSet<String> = HashSet::new();
                for (name, content) in &spec_body.sections {
                    let filename = section_filename(name);
                    let path = sections_dir.join(&filename);
                    write_snapshot_payload(&path, content.as_bytes())?;
                    desired_sections.insert(filename);
                }
                prune_unlisted_files(&sections_dir, &desired_sections)?;
            }
            Err(_) => {
                // Either the body has no gwt-spec header at all (plain Issue),
                // or it looks like a SPEC but the structural parse failed
                // (e.g., the body contains prose / code that happens to match
                // the gwt-spec header pattern, the sections index is malformed,
                // or a referenced comment is missing). In all such cases the
                // Issue cannot be safely exposed as a structured SPEC, so we
                // persist it as a plain Issue: body and meta are cached, but
                // no per-section files are written. A subsequent refresh that
                // arrives with a well-formed SPEC body will rewrite the
                // sections/ tree on the next call.
                let desired_sections: HashSet<String> = HashSet::new();
                prune_unlisted_files(&sections_dir, &desired_sections)?;
            }
        }

        // Finally publish the new generation in meta.json.
        let meta_path = dir.join("meta.json");
        let was_open = fs::read(&meta_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<CacheMeta>(&bytes).ok())
            .is_some_and(|previous| previous.state == "open");
        let meta = CacheMeta::from_snapshot(snapshot, generation.0, released);
        let meta_bytes = serde_json::to_vec_pretty(&meta)?;
        write_atomic(&meta_path, &meta_bytes)?;
        if was_open && snapshot.state == IssueState::Closed {
            self.record_close_intake(snapshot.number)?;
        }
        if released {
            // Both are empty now; a note needs no directories.
            let _ = fs::remove_dir(&sections_dir);
            let _ = fs::remove_dir(&comments_dir);
        }
        Ok(())
    }

    /// Drop one Issue from the cache. Used when the Issue was deleted on
    /// GitHub, where no later refresh would ever report it again.
    pub fn remove_issue(&self, number: IssueNumber) -> Result<(), CacheError> {
        // Like every other change of an Issue, so list readers notice it.
        self.mutate_without_validation(number, || {
            match fs::remove_dir_all(self.issue_dir(number)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(CacheError::Io(error))
                }
                _ => Ok(()),
            }
        })
    }

    fn close_intake_path(&self) -> PathBuf {
        self.root.join(CLOSE_INTAKE_FILE)
    }

    /// The closes this cache took in recently: one record each time a cached
    /// open Issue was written as closed, with the time of that write
    /// (Issue #7643). Unreadable lines are skipped.
    pub fn close_intake_records(&self) -> Vec<CloseIntakeRecord> {
        fs::read_to_string(self.close_intake_path())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// Append one close to the intake record, dropping records older than
    /// [`CLOSE_INTAKE_RETENTION`]: closed Issues grow without bound, so the
    /// record keeps only what "completed today" can still count.
    fn record_close_intake(&self, number: IssueNumber) -> Result<(), CacheError> {
        let directory = self.root.join(".locks");
        fs::create_dir_all(&directory)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(directory.join("close-intake.lock"))?;
        lock.lock_exclusive()?;
        let now = UtcTimestamp::now();
        let mut records: Vec<CloseIntakeRecord> = self
            .close_intake_records()
            .into_iter()
            .filter(|record| {
                UtcTimestamp::parse_rfc3339(&record.ingested_at)
                    .is_some_and(|at| now.signed_duration_since(at) < CLOSE_INTAKE_RETENTION)
            })
            .collect();
        records.push(CloseIntakeRecord {
            number: number.0,
            ingested_at: now.to_rfc3339(),
        });
        let mut bytes = Vec::new();
        for record in &records {
            serde_json::to_writer(&mut bytes, record)?;
            bytes.push(b'\n');
        }
        write_atomic(&self.close_intake_path(), &bytes)?;
        Ok(())
    }

    /// Load only an Issue's cached metadata (state, labels, `updated_at`)
    /// without opening its body or comments. `None` if absent or unreadable.
    pub fn load_meta(&self, number: IssueNumber) -> Option<CacheMeta> {
        let bytes = read_payload(&self.issue_dir(number).join("meta.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// The note a closed Issue left behind, if that is all the cache holds.
    fn load_note(&self, number: IssueNumber) -> Option<IssueSummary> {
        self.load_meta(number)
            .filter(|meta| meta.released)
            .and_then(|_| self.load_summary(number))
    }

    /// Load a full cache entry by issue number. Returns `None` if the issue
    /// is not present in the cache, or only its closed note is.
    pub fn load_entry(&self, number: IssueNumber) -> Option<CacheEntry> {
        self.load_entry_with_comment_scope(number, false)
    }

    /// Load the Issue and its parsed SPEC, retaining only comments referenced
    /// by a modern section index. Legacy SPECs still inspect every comment.
    /// Use `load_entry` for callers that need the complete snapshot.
    pub fn load_entry_with_artifact_comments(&self, number: IssueNumber) -> Option<CacheEntry> {
        self.load_entry_with_comment_scope(number, true)
    }

    fn load_entry_with_comment_scope(
        &self,
        number: IssueNumber,
        artifact_comments_only: bool,
    ) -> Option<CacheEntry> {
        let dir = self.issue_dir(number);
        if !dir.is_dir() {
            return None;
        }
        let meta_bytes = read_payload(&dir.join("meta.json")).ok()?;
        let key = (dir, artifact_comments_only);
        // Judged without the lock, so that no other project waits for the disk.
        let known = loaded_entries()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .cloned();
        if let Some(loaded) = known.filter(|loaded| loaded.stands(&meta_bytes)) {
            return Some(loaded.entry.clone());
        }
        let meta: CacheMeta = serde_json::from_slice(&meta_bytes).ok()?;
        if meta.released {
            return None;
        }
        let dir = &key.0;
        // Stamp each file before reading it: a file replaced in between then
        // differs from its stamp, and the next load reads it again.
        let mut payloads = Vec::new();
        let mut stamped = |path: PathBuf| {
            let stamp = SummaryFileStamp::read(&path).ok().flatten();
            payloads.push((path.clone(), stamp));
            path
        };
        let body = read_payload_string(&stamped(dir.join("body.md"))).ok()?;

        // Use the same header and index parser as SpecBody. A legacy SPEC
        // derives sections from the full comment timeline when no index exists.
        let indexed_comments = if artifact_comments_only && crate::body::parse_header(&body).is_ok()
        {
            crate::body::parse_index_map(&body).ok().map(|index| {
                index
                    .0
                    .into_values()
                    .filter_map(|location| match location {
                        crate::body::SectionLocation::Body => None,
                        crate::body::SectionLocation::Comments(ids) => Some(ids),
                    })
                    .flatten()
                    .collect::<std::collections::BTreeSet<_>>()
            })
        } else {
            None
        };

        // Re-hydrate comment snapshots from the comments/ directory.
        let mut comments: Vec<CommentSnapshot> = Vec::new();
        let comments_dir = dir.join("comments");
        if comments_dir.is_dir() {
            for cid in &meta.comment_ids {
                if indexed_comments
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(cid))
                {
                    continue;
                }
                let path = stamped(comments_dir.join(format!("{cid}.md")));
                if let Ok(body) = read_payload_string(&path) {
                    comments.push(CommentSnapshot {
                        id: CommentId(*cid),
                        body,
                        // We do not persist per-comment updated_at in meta; the
                        // issue-level updated_at is the authoritative cache key
                        // for conditional fetches.
                        updated_at: UpdatedAt::new(meta.updated_at.clone()),
                        origin: meta.comment_origins.get(cid).cloned(),
                    });
                }
            }
        } else if !meta.comment_ids.is_empty() {
            // Listed comments are missing with their directory; watch for it.
            stamped(comments_dir);
        }

        let snapshot = IssueSnapshot {
            number: IssueNumber(meta.number),
            author_login: meta.author_login.clone(),
            title: meta.title.clone(),
            body,
            labels: meta.labels.clone(),
            state: match meta.state.as_str() {
                "closed" => IssueState::Closed,
                _ => IssueState::Open,
            },
            updated_at: UpdatedAt::new(meta.updated_at.clone()),
            comments,
        };

        let entry = CacheEntry::from_snapshot(snapshot);
        let mut loaded = loaded_entries()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if loaded.len() >= LOADED_ENTRY_LIMIT && !loaded.contains_key(&key) {
            loaded.clear();
        }
        loaded.insert(
            key,
            Arc::new(LoadedEntry {
                meta: meta_bytes,
                payloads,
                entry: entry.clone(),
            }),
        );
        Some(entry)
    }

    /// List every readable cache entry stored under the cache root.
    ///
    /// Non-directory entries, non-numeric directory names, and partially
    /// unreadable cache entries are skipped so UI consumers can stay on the
    /// typed cache surface rather than reimplementing the on-disk layout.
    pub fn list_entries(&self) -> Result<Vec<CacheEntry>, CacheError> {
        let entries = fs::read_dir(&self.root)?;
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Ok(number) = name.parse::<u64>() else {
                continue;
            };
            if let Some(cache_entry) = self.load_entry(IssueNumber(number)) {
                out.push(cache_entry);
            }
        }
        Ok(out)
    }

    /// Read the same Issue fields as the list view without opening comments.
    /// `None` when `load_summary` has nothing complete to read.
    pub fn summary_stamp(&self, number: IssueNumber) -> Option<IssueSummaryStamp> {
        IssueSummaryStamp::read(&self.issue_dir(number))
    }

    pub fn load_summary(&self, number: IssueNumber) -> Option<IssueSummary> {
        let directory = self.issue_dir(number);
        if !directory.is_dir() {
            return None;
        }
        read_issue_summary(&directory)
    }

    /// List readable Issue fields without opening comments or parsing SPECs.
    /// Unchanged roots reuse one shared, bounded cache across `Cache` instances;
    /// warm reads inspect only root and writer-stamp metadata. After a change,
    /// only the Issues whose files moved are read again.
    pub fn list_summaries(&self) -> Result<Arc<Vec<Arc<IssueSummary>>>, CacheError> {
        let Some(key) = self.summary_cache_key()? else {
            return Ok(Arc::new(Vec::new()));
        };
        // Reserve a slot before reading payloads. Only readers of this root
        // and generation share the scan. Writers and other roots never wait
        // for filesystem I/O under the registry lock.
        let slot = {
            let mut cached = summary_cache()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = cached.iter().find(|entry| {
                entry.root == self.root && entry.key == key && !entry.evicted.load(Ordering::SeqCst)
            }) {
                Arc::clone(entry)
            } else {
                // A pass that is still running is not waited for.
                let previous = cached
                    .iter()
                    .find(|entry| entry.root == self.root)
                    .and_then(|entry| entry.scan.try_lock().ok()?.clone())
                    .map(|scan| SummaryScan {
                        settled: false,
                        ..scan
                    });
                cached.retain(|entry| entry.root != self.root);
                if cached.len() >= SUMMARY_CACHE_ROOT_LIMIT {
                    cached.remove(0);
                }
                let entry = Arc::new(SummaryCacheEntry {
                    root: self.root.clone(),
                    key,
                    evicted: AtomicBool::new(false),
                    scan: Mutex::new(previous),
                });
                cached.push(Arc::clone(&entry));
                entry
            }
        };
        let mut shared = slot.scan.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(scan) = shared.as_ref().filter(|scan| scan.settled) {
            return Ok(Arc::clone(&scan.rows));
        }

        let known = shared
            .iter()
            .flat_map(|scan| scan.rows.iter().zip(scan.stamps.iter()))
            .map(|(row, stamp)| (row.number, (row, stamp)))
            .collect::<std::collections::HashMap<_, _>>();
        let mut rows = Vec::with_capacity(known.len());
        let mut stamps = Vec::with_capacity(known.len());
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(number) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u64>().ok())
            else {
                continue;
            };
            let directory = entry.path();
            let Some(stamp) = IssueSummaryStamp::read(&directory) else {
                continue;
            };
            let row = match known.get(&number) {
                Some((row, known)) if **known == stamp => Arc::clone(row),
                _ => match read_issue_summary(&directory) {
                    Some(summary) => Arc::new(summary),
                    None => continue,
                },
            };
            rows.push(row);
            stamps.push(stamp);
        }
        drop(known);
        let rows = Arc::new(rows);
        // A refresh overlapping the scan must not make that scan reusable.
        // Like list_entries, a single scan is not a multi-Issue transaction.
        *shared = Some(SummaryScan {
            rows: Arc::clone(&rows),
            stamps: Arc::new(stamps),
            settled: self.summary_cache_key()?.as_ref() == Some(&slot.key),
        });
        Ok(rows)
    }

    /// Read a single section by name. Returns `Ok(None)` if the section is
    /// absent from the cache.
    pub fn read_section(
        &self,
        number: IssueNumber,
        name: &SectionName,
    ) -> Result<Option<String>, CacheError> {
        let path = self
            .issue_dir(number)
            .join("sections")
            .join(section_filename(name));
        match fs::read_to_string(&path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CacheError::Io(e)),
        }
    }

    /// SPEC-2017 T-008 — Atomically rewrite the `labels` array on the
    /// cached `meta.json` for `number`.
    ///
    /// `body.md`, `sections/*`, and `comments/*` are intentionally left
    /// alone — only the labels array is rewritten. Returns
    /// [`CacheError::Io`] when the entry is missing on disk so the
    /// caller can surface a typed error instead of silently succeeding.
    pub fn apply_labels(
        &self,
        number: IssueNumber,
        new_labels: Vec<String>,
    ) -> Result<(), CacheError> {
        self.mutate_without_validation(number, || {
            let meta_path = self.issue_dir(number).join("meta.json");
            let meta_bytes = match fs::read(&meta_path) {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(CacheError::Io(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("issue #{} not in cache", number.0),
                    )));
                }
                Err(err) => return Err(CacheError::Io(err)),
            };
            let mut meta: CacheMeta = serde_json::from_slice(&meta_bytes)?;
            meta.labels = new_labels;
            meta.generation = Some(Uuid::new_v4().to_string());
            let updated_bytes = serde_json::to_vec_pretty(&meta)?;
            write_atomic(&meta_path, &updated_bytes)?;
            Ok(())
        })
    }
}

fn read_payload(path: &Path) -> std::io::Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    #[cfg(test)]
    record_payload_read(path, bytes.len());
    Ok(bytes)
}

fn read_issue_summary(directory: &Path) -> Option<IssueSummary> {
    let body = read_payload_string(&directory.join("body.md")).ok()?;
    let meta_bytes = read_payload(&directory.join("meta.json")).ok()?;
    let meta: CacheMeta = serde_json::from_slice(&meta_bytes).ok()?;
    Some(IssueSummary {
        number: meta.number,
        title: meta.title,
        body,
        labels: meta.labels,
        state: if meta.state == "closed" {
            IssueState::Closed
        } else {
            IssueState::Open
        },
        updated_at: meta.updated_at,
        released: meta.released,
    })
}

fn read_payload_string(path: &Path) -> std::io::Result<String> {
    let text = fs::read_to_string(path)?;
    #[cfg(test)]
    record_payload_read(path, text.len());
    Ok(text)
}

#[cfg(test)]
#[derive(Clone, Copy, Default)]
struct PayloadReads {
    bytes: usize,
    comment_bytes: usize,
}

#[cfg(test)]
std::thread_local! {
    static PAYLOAD_READS: std::cell::Cell<PayloadReads> = const {
        std::cell::Cell::new(PayloadReads { bytes: 0, comment_bytes: 0 })
    };
}

#[cfg(test)]
fn record_payload_read(path: &Path, bytes: usize) {
    PAYLOAD_READS.with(|counter| {
        let mut reads = counter.get();
        reads.bytes += bytes;
        if path.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("comments")) {
            reads.comment_bytes += bytes;
        }
        counter.set(reads);
    });
}

#[cfg(test)]
fn take_payload_reads() -> PayloadReads {
    PAYLOAD_READS.with(std::cell::Cell::take)
}

fn persisted_snapshots_match(left: &IssueSnapshot, right: &IssueSnapshot) -> bool {
    left.number == right.number
        && left.author_login == right.author_login
        && left.title == right.title
        && left.body == right.body
        && left.labels == right.labels
        && left.state == right.state
        && left.updated_at == right.updated_at
        && left.comments.len() == right.comments.len()
        && left
            .comments
            .iter()
            .zip(&right.comments)
            .all(|(left, right)| left.id == right.id && left.body == right.body)
}

/// Write bytes to `path` atomically via a `.tmp-<pid>-<nanos>` sibling file
/// followed by `rename`.
///
/// Exposed (via `cache::write_atomic`) so that other crates in the workspace
/// — notably gwt's hook handlers (SPEC #1942) — can reuse the exact
/// same crash-safe write path for state files like `runtime-state.json`.
/// Not part of the semver-stable surface; `#[doc(hidden)]` keeps it out of
/// generated docs but `pub` is required so the hook code can link against it.
#[doc(hidden)]
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_with_durability(path, bytes, Durability::FlushToDevice)
}

/// Whether an atomic write waits for the storage device before returning.
///
/// Issue #3777: `sync_all` is the only call in this helper that blocks on the
/// device, and on a contended Windows runner it measured 522ms for a
/// half-kilobyte file. A UserPromptSubmit hook performs several such writes
/// under a 200ms budget, so state that the next hook event rewrites anyway
/// asks for [`Durability::RenameOnly`]: the rename still publishes the file
/// whole, only the "survives an OS crash" guarantee is dropped.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Wait for the device. For data that must survive an OS crash.
    FlushToDevice,
    /// Publish atomically without waiting for the device. For transient state
    /// that is rewritten on the next event.
    RenameOnly,
}

#[doc(hidden)]
pub fn write_atomic_with_durability(
    path: &Path,
    bytes: &[u8],
    durability: Durability,
) -> std::io::Result<()> {
    let parent = path.parent().expect("path must have a parent");
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}-{}",
        path.file_name().unwrap().to_string_lossy(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        if durability == Durability::FlushToDevice {
            f.sync_all()?;
        }
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Best-effort cleanup of the tmp file on failure.
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Publish one body, comment or section file of a snapshot.
///
/// A refresh rewrites the whole Issue, and almost all of it is text GitHub
/// has not changed: comments are append-only and a SPEC edit touches one
/// section. A file that already holds these bytes is left alone, so a
/// repeated refresh costs a read instead of a device flush per file
/// (Issue #8121: 569 files were flushed on every scan).
fn write_snapshot_payload(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if fs::read(path).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    #[cfg(test)]
    SNAPSHOT_PAYLOAD_WRITES.with(|writes| writes.set(writes.get() + 1));
    write_atomic(path, bytes)
}

#[cfg(test)]
std::thread_local! {
    static SNAPSHOT_PAYLOAD_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Remove every regular file under `dir` whose filename is not in
/// `keep`. Subdirectories and tmp files (`.*.tmp-*`) are left alone.
/// Errors encountered while reading the directory are propagated;
/// errors from individual `remove_file` calls are also propagated so
/// that a broken cache surfaces loudly instead of silently drifting.
fn prune_unlisted_files(
    dir: &Path,
    keep: &std::collections::HashSet<String>,
) -> std::io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let entry = entry?;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        // Skip the write-atomic tmp staging files — they are
        // transient and deleting them here would race the in-progress
        // writers.
        if name.starts_with('.') {
            continue;
        }
        if !entry.file_type()?.is_file() {
            continue;
        }
        if !keep.contains(name) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Map a [`SectionName`] to a safe-ish filename under `sections/`. We keep
/// slashes by replacing them with `__` so that `contract/api.yaml` lands at
/// `sections/contract__api.yaml.md`.
fn section_filename(name: &SectionName) -> String {
    let sanitized = name.0.replace('/', "__");
    if sanitized.ends_with(".md") {
        sanitized
    } else {
        format!("{sanitized}.md")
    }
}

#[cfg(test)]
mod snapshot_payload_tests {
    use super::*;

    fn snapshot(second_comment: &str) -> IssueSnapshot {
        IssueSnapshot {
            author_login: None,
            number: IssueNumber(7),
            title: "Issue 7".into(),
            body: "plain body".into(),
            labels: Vec::new(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("t1"),
            comments: [(1, "first comment"), (2, second_comment)]
                .into_iter()
                .map(|(id, body)| CommentSnapshot {
                    id: CommentId(id),
                    body: body.into(),
                    updated_at: UpdatedAt::new("t1"),
                    origin: None,
                })
                .collect(),
        }
    }

    /// Issue #7007: who wrote a comment and when survives the cache, and a
    /// comment cached without them stays readable.
    #[test]
    fn a_comment_keeps_its_author_and_time() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::new(root.path().to_path_buf());
        let mut written = snapshot("second comment");
        written.comments[1].origin = CommentOrigin::from_json(&serde_json::json!({
            "createdAt": "2026-12-24T00:00:00Z",
            "author": { "login": "helper", "__typename": "Bot" },
        }));
        cache.write_snapshot(&written).unwrap();
        let comments = cache.load_entry(IssueNumber(7)).unwrap().snapshot.comments;
        assert_eq!(comments[0].origin, None);
        let origin = comments[1].origin.as_ref().unwrap();
        assert_eq!(origin.author_login.as_deref(), Some("helper[bot]"));
        assert_eq!(origin.created_at, "2026-12-24T00:00:00Z");
    }

    /// Issue #8121: refreshing an Issue again rewrites only what changed.
    #[test]
    fn a_repeated_snapshot_rewrites_only_the_changed_payload() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::new(root.path().to_path_buf());
        cache.write_snapshot(&snapshot("second comment")).unwrap();
        let comments = root.path().join("7").join("comments");

        SNAPSHOT_PAYLOAD_WRITES.with(std::cell::Cell::take);
        cache.write_snapshot(&snapshot("second comment")).unwrap();
        assert_eq!(SNAPSHOT_PAYLOAD_WRITES.with(std::cell::Cell::take), 0);

        cache.write_snapshot(&snapshot("edited comment")).unwrap();
        assert_eq!(SNAPSHOT_PAYLOAD_WRITES.with(std::cell::Cell::take), 1);
        assert_eq!(
            fs::read_to_string(comments.join("2.md")).unwrap(),
            "edited comment"
        );
        assert_eq!(
            fs::read_to_string(comments.join("1.md")).unwrap(),
            "first comment"
        );
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;
    use std::{sync::Arc, time::Instant};
    use tempfile::TempDir;

    fn fixture(root: &Path, number: u64, body: &str, comment: &str) {
        let directory = root.join(number.to_string());
        fs::create_dir_all(directory.join("comments")).unwrap();
        fs::write(directory.join("body.md"), body).unwrap();
        fs::write(directory.join("comments/1.md"), comment).unwrap();
        fs::write(
            directory.join("meta.json"),
            serde_json::to_vec(&CacheMeta {
                author_login: None,
                number,
                title: format!("Issue {number}"),
                labels: vec!["category-ready".to_owned()],
                state: "open".to_owned(),
                updated_at: "2026-10-14T00:00:00Z".to_owned(),
                comment_ids: vec![1],
                comment_origins: BTreeMap::new(),
                generation: Some("fixture".to_owned()),
                released: false,
            })
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn artifact_comment_read_matches_full_spec_without_reading_discussion() {
        let temp = TempDir::new().unwrap();
        let body = "<!-- gwt-spec id=1 version=1 -->\n<!-- sections:\nplan=comment:1\n-->";
        let artifact =
            "<!-- artifact:plan BEGIN -->\nImplementation plan\n<!-- artifact:plan END -->";
        fixture(temp.path(), 1, body, artifact);
        let dir = temp.path().join("1");
        let comment = "discussion only".repeat(1024);
        fs::write(dir.join("comments/2.md"), &comment).unwrap();
        let meta_path = dir.join("meta.json");
        let mut meta: CacheMeta = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        meta.comment_ids.push(2);
        fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
        let cache = Cache::new(temp.path().to_path_buf());

        let _ = take_payload_reads();
        let full = cache.load_entry(IssueNumber(1)).unwrap();
        assert_eq!(
            take_payload_reads().comment_bytes,
            artifact.len() + comment.len()
        );
        let projected = cache
            .load_entry_with_artifact_comments(IssueNumber(1))
            .unwrap();
        assert_eq!(take_payload_reads().comment_bytes, artifact.len());
        assert_eq!(projected.spec_body, full.spec_body);
        assert!(projected.spec_parse_error.is_none());

        // A stale on-disk comment that meta no longer lists must not make the
        // projection look healthy.
        meta.comment_ids.remove(0);
        fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
        let full = cache.load_entry(IssueNumber(1)).unwrap();
        let projected = cache
            .load_entry_with_artifact_comments(IssueNumber(1))
            .unwrap();
        assert!(full.spec_parse_error.is_some());
        assert_eq!(projected.spec_parse_error, full.spec_parse_error);
    }

    /// Issue #8121: the Issue scan loads every SPEC candidate on every pass.
    /// An entry whose files stand as they were read is not read again.
    #[test]
    fn an_unchanged_entry_is_loaded_without_reading_its_payloads_again() {
        let temp = TempDir::new().unwrap();
        let body = "<!-- gwt-spec id=1 version=1 -->\n<!-- sections:\nplan=comment:1\n-->";
        let artifact = "<!-- artifact:plan BEGIN -->\nPlan\n<!-- artifact:plan END -->";
        fixture(temp.path(), 1, body, artifact);
        let dir = temp.path().join("1");
        let meta_len = fs::read(dir.join("meta.json")).unwrap().len();
        let cache = Cache::new(temp.path().to_path_buf());
        let load = || {
            let _ = take_payload_reads();
            let entry = cache.load_entry(IssueNumber(1)).unwrap();
            (entry, take_payload_reads().bytes)
        };

        let (first, cold) = load();
        assert_eq!(cold, meta_len + body.len() + artifact.len());
        let (again, warm) = load();
        assert_eq!(again, first);
        assert_eq!(
            warm, meta_len,
            "only the metadata is read to judge the entry"
        );
        // The artifact-only view is its own reading of the same files.
        let projected = cache
            .load_entry_with_artifact_comments(IssueNumber(1))
            .unwrap();
        assert_eq!(projected, first);

        // A comment replaced in place, with the metadata untouched.
        let edited = artifact.replace("Plan", "Another plan");
        fs::write(dir.join("comments/1.md"), &edited).unwrap();
        let (reloaded, bytes) = load();
        assert_eq!(bytes, meta_len + body.len() + edited.len());
        assert_ne!(reloaded.spec_body, first.spec_body);

        let rewritten = body.replace("version=1", "version=2");
        fs::write(dir.join("body.md"), &rewritten).unwrap();
        let (reloaded, _) = load();
        assert_eq!(reloaded.snapshot.body, rewritten);

        // The metadata alone decides which comments belong to the entry.
        let meta_path = dir.join("meta.json");
        let mut meta: CacheMeta = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        meta.title = "Renamed".to_owned();
        fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
        let (reloaded, _) = load();
        assert_eq!(reloaded.snapshot.title, "Renamed");

        // A comment the metadata lists but the disk lacks is watched too.
        fs::remove_file(dir.join("comments/1.md")).unwrap();
        let (missing, _) = load();
        assert!(missing.snapshot.comments.is_empty());
        fs::write(dir.join("comments/1.md"), artifact).unwrap();
        let (restored, _) = load();
        assert_eq!(restored.snapshot.comments.len(), 1);
    }

    #[test]
    fn summaries_share_one_cold_scan_for_concurrent_windows() {
        let temp = TempDir::new().unwrap();
        for number in 1..=128 {
            fixture(temp.path(), number, "body", "comment");
        }
        let start = std::sync::Barrier::new(2);
        let read = || {
            let cache = Cache::new(temp.path().to_path_buf());
            let _ = take_payload_reads();
            start.wait();
            let rows = cache.list_summaries().unwrap();
            (rows, take_payload_reads().bytes)
        };
        let ((first, a), (second, b)) = std::thread::scope(|scope| {
            let other = scope.spawn(read);
            (read(), other.join().unwrap())
        });
        assert_eq!(first.len(), 128);
        assert_eq!(a.min(b), 0, "payload bytes per window: {a}, {b}");
        assert!(a.max(b) > 0);
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn summaries_share_warm_cache_without_payload_or_comment_reads() {
        let temp = TempDir::new().unwrap();
        fixture(temp.path(), 1, "summary body", "large comment");
        let cache = Cache::new(temp.path().to_path_buf());
        let _ = take_payload_reads();
        let single = cache.load_summary(IssueNumber(1)).unwrap();
        let single_reads = take_payload_reads();
        assert_eq!(single_reads.comment_bytes, 0);
        assert!(single_reads.bytes > 0);
        assert!(cache.load_summary(IssueNumber(2)).is_none());

        let cold = cache.list_summaries().unwrap();
        let reads = take_payload_reads();
        assert_eq!(cold[0].body, "summary body");
        assert_eq!(*cold[0], single);
        assert_eq!(reads.comment_bytes, 0);
        assert!(reads.bytes > 0);

        let warm = Cache::new(temp.path().to_path_buf())
            .list_summaries()
            .unwrap();
        assert!(Arc::ptr_eq(&cold, &warm));
        assert_eq!(take_payload_reads().bytes, 0);
    }

    #[test]
    fn summaries_invalidate_for_every_canonical_writer_and_root_changes() {
        let temp = TempDir::new().unwrap();
        fixture(temp.path(), 1, "body", "comment");
        let reader = Cache::new(temp.path().to_path_buf());
        let writer = Cache::new(temp.path().to_path_buf());
        let first = reader.list_summaries().unwrap();
        writer
            .apply_labels(IssueNumber(1), vec!["category-verify".to_owned()])
            .unwrap();
        assert_eq!(
            reader.list_summaries().unwrap()[0].labels,
            ["category-verify"]
        );

        let mut snapshot = writer.load_entry(IssueNumber(1)).unwrap().snapshot;
        snapshot.title = "snapshot write".to_owned();
        writer.write_snapshot(&snapshot).unwrap();
        assert_eq!(reader.list_summaries().unwrap()[0].title, snapshot.title);
        let generation = writer.current_generation(IssueNumber(1)).unwrap();
        snapshot.title = "conditional write".to_owned();
        assert!(writer
            .write_snapshot_if_generation(&snapshot, generation.as_ref())
            .unwrap()
            .is_some());
        assert_eq!(reader.list_summaries().unwrap()[0].title, snapshot.title);
        snapshot.title = "receipt write".to_owned();
        writer.write_snapshot_with_receipt(&snapshot).unwrap();
        let updated = reader.list_summaries().unwrap();
        assert_eq!(updated[0].title, snapshot.title);
        assert!(!Arc::ptr_eq(&first, &updated));

        fixture(temp.path(), 2, "new issue", "comment");
        assert_eq!(reader.list_summaries().unwrap().len(), 2);
        fs::remove_dir_all(temp.path().join("2")).unwrap();
        assert_eq!(reader.list_summaries().unwrap().len(), 1);

        let other = TempDir::new().unwrap();
        fixture(other.path(), 1, "other root", "comment");
        assert_eq!(
            Cache::new(other.path().to_path_buf())
                .list_summaries()
                .unwrap()[0]
                .body,
            "other root"
        );
        assert_eq!(reader.list_summaries().unwrap()[0].body, "body");
    }

    #[test]
    fn summaries_skip_malformed_entries_and_absent_roots() {
        let temp = TempDir::new().unwrap();
        let cache = Cache::new(temp.path().join("absent"));
        assert!(cache.list_summaries().unwrap().is_empty());
        fixture(temp.path(), 1, "readable", "comment");
        fixture(temp.path(), 2, "bad", "comment");
        fs::write(temp.path().join("2/meta.json"), "broken").unwrap();
        let summaries = Cache::new(temp.path().to_path_buf())
            .list_summaries()
            .unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].number, 1);
    }

    #[test]
    fn summaries_observe_an_external_generation_stamp() {
        let temp = TempDir::new().unwrap();
        fixture(temp.path(), 1, "before external write", "comment");
        let cache = Cache::new(temp.path().to_path_buf());
        let before = cache.list_summaries().unwrap();

        // An independent process cannot evict this process's memory cache.
        // Publish its disk change directly, including the writer stamp.
        fs::write(temp.path().join("1/body.md"), "after external write").unwrap();
        write_atomic_with_durability(
            &temp.path().join(SUMMARY_GENERATION_FILE),
            Uuid::new_v4().to_string().as_bytes(),
            Durability::RenameOnly,
        )
        .unwrap();
        let after = cache.list_summaries().unwrap();
        assert!(!Arc::ptr_eq(&before, &after));
        assert_eq!(after[0].body, "after external write");
    }

    #[test]
    fn summaries_read_only_the_issue_that_changed() {
        let temp = TempDir::new().unwrap();
        for number in 1..=64 {
            fixture(temp.path(), number, "body", "comment");
        }
        let cache = Cache::new(temp.path().to_path_buf());
        let first = cache.list_summaries().unwrap();
        let mut snapshot = cache.load_entry(IssueNumber(7)).unwrap().snapshot;
        snapshot.body = "changed body".to_owned();
        cache.write_snapshot(&snapshot).unwrap();
        let meta_len = fs::metadata(temp.path().join("7/meta.json")).unwrap().len() as usize;
        let _ = take_payload_reads();

        let second = cache.list_summaries().unwrap();
        assert_eq!(
            take_payload_reads().bytes,
            snapshot.body.len() + meta_len,
            "the other Issues keep their rows"
        );
        let row = |rows: &[Arc<IssueSummary>], number| {
            Arc::clone(rows.iter().find(|row| row.number == number).unwrap())
        };
        assert_eq!(second.len(), 64);
        assert_eq!(row(&second, 7).body, "changed body");
        assert!(Arc::ptr_eq(&row(&first, 8), &row(&second, 8)));
    }

    /// A sync writes Issue after Issue, so a pass often ends in another
    /// generation than it began in. The next pass still keeps its rows.
    #[test]
    fn summaries_keep_the_rows_of_a_pass_that_a_writer_overlapped() {
        let temp = TempDir::new().unwrap();
        for number in 1..=8 {
            fixture(temp.path(), number, "body", "comment");
        }
        let cache = Cache::new(temp.path().to_path_buf());
        let first = cache.list_summaries().unwrap();
        for entry in summary_cache().lock().unwrap().iter() {
            if entry.root == temp.path() {
                entry.scan.lock().unwrap().as_mut().unwrap().settled = false;
            }
        }
        let _ = take_payload_reads();
        let second = cache.list_summaries().unwrap();
        assert_eq!(take_payload_reads().bytes, 0);
        assert_eq!(first, second);
        assert!(!Arc::ptr_eq(&first, &second), "the pass ran again");
    }

    #[test]
    fn summaries_1500_issue_read_cost() {
        let temp = TempDir::new().unwrap();
        let body = "body content\n".repeat(160);
        let comment = "comment content\n".repeat(1024);
        for number in 1..=1500 {
            fixture(temp.path(), number, &body, &comment);
        }
        let cache = Cache::new(temp.path().to_path_buf());
        // Compare repeated reads on both sides, after the old path has also
        // warmed the operating system's filesystem cache.
        assert_eq!(cache.list_entries().unwrap().len(), 1500);
        let _ = take_payload_reads();
        let started = Instant::now();
        let old = cache.list_entries().unwrap();
        let before_time = started.elapsed();
        let before_reads = take_payload_reads();
        let started = Instant::now();
        let cold = cache.list_summaries().unwrap();
        let cold_time = started.elapsed();
        let cold_reads = take_payload_reads();
        let started = Instant::now();
        let warm = cache.list_summaries().unwrap();
        let warm_time = started.elapsed();
        let warm_reads = take_payload_reads();
        assert_eq!(old.len(), 1500);
        assert_eq!(cold.len(), old.len());
        assert!(Arc::ptr_eq(&cold, &warm));
        assert_eq!(before_reads.comment_bytes, comment.len() * 1500);
        assert_eq!(cold_reads.comment_bytes, 0);
        assert!(cold_reads.bytes < before_reads.bytes);
        assert_eq!(warm_reads.bytes, 0);
        println!(
            "1500 issues: before={}us/{}bytes, cold={}us/{}bytes, warm={}us/{}bytes",
            before_time.as_micros(),
            before_reads.bytes,
            cold_time.as_micros(),
            cold_reads.bytes,
            warm_time.as_micros(),
            warm_reads.bytes,
        );
    }
}
