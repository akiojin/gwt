//! Issue #8121: an append-only overlay beside `works.json`.
//!
//! One Work update used to decode, hash and rewrite the whole Work history,
//! which grows with the age of the project rather than with the update. A host
//! process now appends the Works it changed, with the close-proof identities
//! that update accepted, to `works.overlay.jsonl` and leaves `works.json` and
//! its proof untouched. Every reader folds the records that name the exact
//! `works.json` bytes they sit beside back onto the decoded projection, and
//! every whole-file publication includes them and then discards the overlay.
//!
//! A record is bound to the SHA-256 of the `works.json` it extends, so a
//! record that survives a publication (the process died before the discard)
//! is ignored instead of being applied twice.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::workspace_projection::work_items::{MAX_WORK_AGENT_REFS, MAX_WORK_BOARD_REFS};

const OVERLAY_VERSION: u32 = 1;
/// A publication folds the overlay once it holds this many records ...
const MAX_OVERLAY_RECORDS: usize = 256;
/// ... or this many bytes.
const MAX_OVERLAY_BYTES: u64 = 32 * 1024 * 1024;
/// An update that touches more Works than this is a rebuild, not an update.
const MAX_OVERLAY_UPSERTS: usize = 8;

static OVERLAY_WRITES: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    pub(super) static OVERLAY_WRITES_OVERRIDE: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Let this process append Work updates to the overlay and reuse the decoded
/// projection between them. Only long-lived hosts call this: a one-shot
/// process gains nothing from a cache and keeps publishing whole files, which
/// folds whatever overlay it finds.
pub fn enable_work_items_overlay_writes() {
    OVERLAY_WRITES.store(true, Ordering::Relaxed);
}

pub(super) fn writes_enabled() -> bool {
    #[cfg(test)]
    if let Some(enabled) = OVERLAY_WRITES_OVERRIDE.with(std::cell::Cell::get) {
        return enabled;
    }
    OVERLAY_WRITES.load(Ordering::Relaxed)
}

static SHARED_READS: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    pub(super) static SHARED_READS_OVERRIDE: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// Let this process decode the Works once and reuse them while the files do
/// not change. A one-shot command reads the Works several times to answer
/// one request; it still publishes whole files.
pub fn enable_work_items_shared_reads() {
    SHARED_READS.store(true, Ordering::Relaxed);
}

/// Whether this process keeps the Works it decoded.
pub(super) fn reads_enabled() -> bool {
    #[cfg(test)]
    if SHARED_READS_OVERRIDE.with(std::cell::Cell::get) {
        return true;
    }
    writes_enabled() || SHARED_READS.load(Ordering::Relaxed)
}

pub(super) fn overlay_path(works_path: &Path) -> PathBuf {
    works_path.with_extension("overlay.jsonl")
}

/// The overlay beside `works_path`: the file whose change, like a change of
/// `works.json` itself, means the Works changed.
pub fn workspace_work_items_overlay_path(works_path: &Path) -> PathBuf {
    overlay_path(works_path)
}

/// Fold the overlay beside `works_path` onto Works that were decoded from
/// `bytes` exactly as stored, for a reader that must not migrate them.
pub fn apply_stored_workspace_work_items_overlay(
    works_path: &Path,
    bytes: &[u8],
    stored: &mut WorkItemsProjection,
) -> Result<()> {
    let overlay = read_overlay_bytes(works_path)?;
    apply_to_raw(works_path, bytes, overlay.as_deref(), stored).map(|_| ())
}

/// Close-proof entries an overlay record replaces: `None` removes the Work's
/// entry, exactly as a publication that accepted nothing for it would.
pub(super) type ProofOverrides = BTreeMap<String, Option<BTreeMap<String, String>>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OverlayRecord {
    version: u32,
    /// SHA-256 of the `works.json` bytes this record extends.
    base: String,
    updated_at: UtcTimestamp,
    /// Changed or new Works in the form a publication would have stored.
    upserts: Vec<WorkItem>,
    /// Where each upsert sits in the Work list after this update, ascending.
    positions: Vec<usize>,
    proofs: ProofOverrides,
}

/// The Works one update changed, relative to the projection it started from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkItemsDelta {
    updated_at: UtcTimestamp,
    upserts: Vec<WorkItem>,
    /// Where each upsert sits in the Work list after this update, ascending.
    positions: Vec<usize>,
}

impl WorkItemsDelta {
    pub(super) fn apply_to(&self, projection: &mut WorkItemsProjection) {
        upsert_work_items(projection, &self.upserts, &self.positions);
        projection.updated_at = self.updated_at;
    }
}

/// Replace or add `upserts` so each ends up at its recorded position. An
/// update keeps the Works it did not touch in their order, so placing the
/// touched ones reproduces the whole list.
fn upsert_work_items(
    projection: &mut WorkItemsProjection,
    upserts: &[WorkItem],
    positions: &[usize],
) {
    projection
        .work_items
        .retain(|item| !upserts.iter().any(|upsert| upsert.id == item.id));
    for (index, upsert) in upserts.iter().enumerate() {
        let position = positions
            .get(index)
            .copied()
            .unwrap_or(usize::MAX)
            .min(projection.work_items.len());
        projection.work_items.insert(position, upsert.clone());
    }
}

fn malformed_overlay(path: &Path, detail: impl std::fmt::Display) -> GwtError {
    GwtError::Other(format!(
        "malformed Work overlay {}: {detail}; inspect execution.status for available recoveries",
        path.display()
    ))
}

/// The complete lines of an overlay. An unterminated tail is an append that
/// never finished and is not part of the state.
fn complete_lines(bytes: &[u8]) -> &[u8] {
    match bytes.iter().rposition(|byte| *byte == b'\n') {
        Some(end) => &bytes[..=end],
        None => &[],
    }
}

fn parse_records(path: &Path, lines: &[u8]) -> Result<Vec<OverlayRecord>> {
    lines
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let record: OverlayRecord =
                serde_json::from_slice(line).map_err(|error| malformed_overlay(path, error))?;
            if record.version != OVERLAY_VERSION
                || record.positions.len() != record.upserts.len()
                || !record.positions.is_sorted()
            {
                return Err(malformed_overlay(
                    path,
                    format_args!("unsupported record (version {})", record.version),
                ));
            }
            Ok(record)
        })
        .collect()
}

pub(super) fn read_overlay_bytes(works_path: &Path) -> Result<Option<Vec<u8>>> {
    let path = overlay_path(works_path);
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(WorkspaceStateLoadError::io(&path, error).into()),
    }
}

/// The overlay records that extend the `works.json` whose hash is `base`.
fn records_for_base(
    works_path: &Path,
    overlay: Option<&[u8]>,
    base: impl FnOnce() -> String,
) -> Result<Vec<OverlayRecord>> {
    let lines = overlay.map(complete_lines).unwrap_or_default();
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let base = base();
    Ok(parse_records(&overlay_path(works_path), lines)?
        .into_iter()
        .filter(|record| record.base == base)
        .collect())
}

/// Fold the overlay onto strictly decoded `works.json` bytes, before any
/// read-time migration, so the result is what a publication would have stored.
pub(super) fn apply_to_raw(
    works_path: &Path,
    bytes: &[u8],
    overlay: Option<&[u8]>,
    raw: &mut WorkItemsProjection,
) -> Result<ProofOverrides> {
    let mut proofs = ProofOverrides::new();
    for record in records_for_base(works_path, overlay, || close_projection_hash(bytes))? {
        upsert_work_items(raw, &record.upserts, &record.positions);
        raw.updated_at = record.updated_at;
        proofs.extend(record.proofs);
    }
    Ok(proofs)
}

pub(super) fn apply_proof_overrides(events: &mut ProjectedCloseEvents, overrides: ProofOverrides) {
    for (work_id, accepted) in overrides {
        match accepted {
            Some(accepted) => {
                events.insert(work_id, accepted);
            }
            None => {
                events.remove(&work_id);
            }
        }
    }
}

/// The accepted close identities of the logical Works: the proof snapshot
/// bound to `works.json`, with the entries the overlay replaces.
pub(super) struct CloseProof {
    base: Arc<ProjectedCloseEvents>,
    overrides: ProofOverrides,
}

impl CloseProof {
    pub(super) fn new(base: ProjectedCloseEvents, overrides: ProofOverrides) -> Self {
        Self {
            base: Arc::new(base),
            overrides,
        }
    }

    /// The accepted close identities of one Work.
    pub(super) fn get(&self, work_id: &str) -> Option<&BTreeMap<String, String>> {
        match self.overrides.get(work_id) {
            Some(replaced) => replaced.as_ref(),
            None => self.base.get(work_id),
        }
    }
}

/// The close proof of the logical Works a host holds, without reading
/// `works.json` or decoding the proof file again.
pub(super) fn held_close_proof(works_path: &Path) -> Result<Option<CloseProof>> {
    let Some(state) = logical_works(works_path)? else {
        return Ok(None);
    };
    Ok(
        base_proof(works_path, &state.base_hash)?.map(|base| CloseProof {
            base,
            overrides: state.proofs,
        }),
    )
}

/// The logical Works a host holds, shared instead of copied, for a reader
/// that does not change them.
pub(super) fn shared_works(works_path: &Path) -> Result<Option<Arc<WorkItemsProjection>>> {
    Ok(logical_works(works_path)?.map(|state| state.projection))
}

/// The close-proof entries the overlay beside `works_path` replaces.
pub(super) fn proof_overrides(works_path: &Path, bytes: &[u8]) -> Result<ProofOverrides> {
    let overlay = read_overlay_bytes(works_path)?;
    let mut proofs = ProofOverrides::new();
    for record in records_for_base(works_path, overlay.as_deref(), || {
        close_projection_hash(bytes)
    })? {
        proofs.extend(record.proofs);
    }
    Ok(proofs)
}

/// Remove the overlay a whole-file publication has just made obsolete.
pub(super) fn discard(works_path: &Path) -> Result<()> {
    forget(works_path);
    let path = overlay_path(works_path);
    match fs::remove_file(&path) {
        Ok(()) => match path.parent() {
            Some(parent) => sync_directory(parent),
            None => Ok(()),
        },
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Identity of one file's content for as long as nothing rewrites it. Every
/// writer of these files replaces them by rename, which changes the inode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileIdentity {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    inode: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
}

fn file_identity(path: &Path) -> Result<Option<FileIdentity>> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(WorkspaceStateLoadError::io(path, error).into()),
    };
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Some(FileIdentity {
        len: metadata.len(),
        modified: metadata
            .modified()
            .map_err(|error| WorkspaceStateLoadError::io(path, error))?,
        #[cfg(unix)]
        inode: (metadata.dev(), metadata.ino()),
        #[cfg(unix)]
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    }))
}

/// `works.json` with its overlay folded in, as every reader sees it.
#[derive(Clone)]
pub(super) struct LogicalWorks {
    /// SHA-256 of the `works.json` bytes underneath.
    pub(super) base_hash: String,
    pub(super) projection: Arc<WorkItemsProjection>,
    proofs: ProofOverrides,
    /// Stored Works a read compacts, so their stored and decoded forms differ.
    uncompacted: Arc<HashSet<String>>,
    /// Bytes of the overlay's complete lines already folded in.
    overlay_len: u64,
    records: usize,
}

struct CachedLogicalWorks {
    works: FileIdentity,
    detachments: Option<FileIdentity>,
    state: LogicalWorks,
    /// The proof snapshot bound to these `works.json` bytes, once an update
    /// needed it, with the identity of the proof file it was read from.
    proof: Option<(FileIdentity, Arc<ProjectedCloseEvents>)>,
}

/// The projections of the projects this host has open. Kept short: one
/// decoded history is hundreds of megabytes.
///
/// Files are read under the lock of one entry, never under the one all projects
/// share.
static LOGICAL_WORKS: Mutex<Vec<KnownWorks>> = Mutex::new(Vec::new());

/// The size of `works.json`, its path and what it holds; last used last.
type KnownWorks = (u64, PathBuf, Arc<Mutex<CachedLogicalWorks>>);

/// Larger files are counted, smaller ones are weighed: the history of one busy
/// project alone is over the limit for the small ones, and reading two of them
/// made the host decode it again (Issue #8631).
const LARGE_WORKS_BYTES: u64 = 4 << 20;
/// The large files looked at last, whatever their size.
const MAX_CACHED_LARGE_WORKS: usize = 2;
/// The small ones looked at last, while all of them stay below this.
// Tests run in one process on many threads, each with a store of its own, and
// must not evict one another's Works.
const MAX_CACHED_SMALL_WORKS_BYTES: u64 = if cfg!(test) { u64::MAX } else { 16 << 20 };

/// Which of the `held` files, the one used longest ago first, make room for
/// another one of `incoming` bytes. A file makes room only for its like.
fn works_to_forget(held: &[u64], incoming: u64, small_limit: u64) -> Vec<bool> {
    let is_large = |bytes: u64| bytes > LARGE_WORKS_BYTES;
    let (mut large, mut small) = if is_large(incoming) {
        (1, 0)
    } else {
        (0, incoming)
    };
    let mut forgotten = held
        .iter()
        .rev()
        .map(|&bytes| {
            if is_large(bytes) {
                large += 1;
                is_large(incoming) && large > MAX_CACHED_LARGE_WORKS
            } else {
                small += bytes;
                !is_large(incoming) && small > small_limit
            }
        })
        .collect::<Vec<_>>();
    forgotten.reverse();
    forgotten
}

fn cache() -> std::sync::MutexGuard<'static, Vec<KnownWorks>> {
    LOGICAL_WORKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn forget(works_path: &Path) {
    cache().retain(|(_, path, _)| path != works_path);
}

fn known(works_path: &Path) -> Option<Arc<Mutex<CachedLogicalWorks>>> {
    let mut cache = cache();
    let position = cache.iter().position(|(_, path, _)| path == works_path)?;
    let entry = cache.remove(position);
    let cached = Arc::clone(&entry.2);
    cache.push(entry);
    Some(cached)
}

fn lock(cached: &Mutex<CachedLogicalWorks>) -> std::sync::MutexGuard<'_, CachedLogicalWorks> {
    cached
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a reader captured while it held the Work lock.
pub(super) enum LogicalWorksSnapshot {
    Cached(LogicalWorks),
    Bytes {
        works: FileIdentity,
        detachments_identity: Option<FileIdentity>,
        bytes: Vec<u8>,
        detachments: ContainerDetachments,
        overlay: Option<Vec<u8>>,
    },
}

/// Fold the overlay lines appended since `cached` was built. `false`: the
/// cached state no longer describes the files.
fn advance(works_path: &Path, cached: &mut CachedLogicalWorks) -> Result<bool> {
    let path = overlay_path(works_path);
    let mut file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(cached.state.overlay_len == 0)
        }
        Err(error) => return Err(WorkspaceStateLoadError::io(&path, error).into()),
    };
    let len = file
        .metadata()
        .map_err(|error| WorkspaceStateLoadError::io(&path, error))?
        .len();
    if len < cached.state.overlay_len {
        return Ok(false);
    }
    if len == cached.state.overlay_len {
        return Ok(true);
    }
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(cached.state.overlay_len))
        .and_then(|_| file.read_to_end(&mut tail))
        .map_err(|error| WorkspaceStateLoadError::io(&path, error))?;
    let lines = complete_lines(&tail);
    let records = parse_records(&path, lines)?;
    if records
        .iter()
        .any(|record| record.base != cached.state.base_hash)
    {
        return Ok(false);
    }
    if records.is_empty() {
        return Ok(true);
    }
    let detachments = load_container_detachments(works_path)?;
    let projection = Arc::make_mut(&mut cached.state.projection);
    for record in records {
        let mut upserts = WorkItemsProjection {
            updated_at: record.updated_at,
            work_items: record.upserts,
        };
        finish_decoded_work_items(&mut upserts, &detachments);
        upsert_work_items(projection, &upserts.work_items, &record.positions);
        projection.updated_at = record.updated_at;
        cached.state.proofs.extend(record.proofs);
        cached.state.records += 1;
    }
    cached.state.overlay_len += lines.len() as u64;
    Ok(true)
}

/// Capture the logical Works. Cheap when this process already decoded the
/// same files; otherwise the bytes to decode once the lock is released.
pub(super) fn snapshot(works_path: &Path) -> Result<Option<LogicalWorksSnapshot>> {
    let Some(works) = file_identity(works_path)? else {
        forget(works_path);
        return Ok(None);
    };
    let detachments_identity = file_identity(&container_detachments_path(works_path))?;
    if let Some(entry) = known(works_path) {
        let mut cached = lock(&entry);
        if cached.works == works && cached.detachments == detachments_identity {
            if advance(works_path, &mut cached)? {
                return Ok(Some(LogicalWorksSnapshot::Cached(cached.state.clone())));
            }
            cache().retain(|(_, _, known)| !Arc::ptr_eq(known, &entry));
        }
    }
    let Some(bytes) = read_workspace_work_items_bytes(works_path)? else {
        return Ok(None);
    };
    let detachments = load_container_detachments(works_path)?;
    let overlay = read_overlay_bytes(works_path)?;
    // The identity must describe exactly the bytes read above.
    if file_identity(works_path)?.as_ref() != Some(&works)
        || file_identity(&container_detachments_path(works_path))? != detachments_identity
    {
        return Err(GwtError::WorkEventsIntakeSnapshotChanged);
    }
    Ok(Some(LogicalWorksSnapshot::Bytes {
        works,
        detachments_identity,
        bytes,
        detachments,
        overlay,
    }))
}

/// Decode a captured snapshot and remember it for the next reader.
pub(super) fn resolve(works_path: &Path, snapshot: LogicalWorksSnapshot) -> Result<LogicalWorks> {
    let (works, detachments_identity, bytes, detachments, overlay) = match snapshot {
        LogicalWorksSnapshot::Cached(state) => return Ok(state),
        LogicalWorksSnapshot::Bytes {
            works,
            detachments_identity,
            bytes,
            detachments,
            overlay,
        } => (works, detachments_identity, bytes, detachments, overlay),
    };
    let base_hash = close_projection_hash(&bytes);
    let mut projection = strict_decode_work_items(works_path, &bytes)?;
    let mut uncompacted = projection
        .work_items
        .iter()
        .filter(|item| work_item_needs_compaction(item))
        .map(|item| item.id.clone())
        .collect::<HashSet<_>>();
    let lines = overlay.as_deref().map(complete_lines).unwrap_or_default();
    let mut proofs = ProofOverrides::new();
    let mut records = 0;
    for record in parse_records(&overlay_path(works_path), lines)? {
        if record.base != base_hash {
            continue;
        }
        for upsert in &record.upserts {
            uncompacted.remove(&upsert.id);
        }
        upsert_work_items(&mut projection, &record.upserts, &record.positions);
        projection.updated_at = record.updated_at;
        proofs.extend(record.proofs);
        records += 1;
    }
    drop(bytes);
    finish_decoded_work_items(&mut projection, &detachments);
    let state = LogicalWorks {
        base_hash,
        projection: Arc::new(projection),
        proofs,
        uncompacted: Arc::new(uncompacted),
        overlay_len: lines.len() as u64,
        records,
    };
    let mut cache = cache();
    cache.retain(|(_, path, _)| path != works_path);
    let held: Vec<u64> = cache.iter().map(|(bytes, ..)| *bytes).collect();
    let mut forgotten = works_to_forget(&held, works.len, MAX_CACHED_SMALL_WORKS_BYTES).into_iter();
    cache.retain(|_| !forgotten.next().unwrap_or(false));
    let bytes = works.len;
    let cached = CachedLogicalWorks {
        works,
        detachments: detachments_identity,
        state: state.clone(),
        proof: None,
    };
    cache.push((
        bytes,
        works_path.to_path_buf(),
        Arc::new(Mutex::new(cached)),
    ));
    Ok(state)
}

/// The accepted close identities of the proof snapshot bound to the
/// `works.json` whose hash is `base_hash`, or `None` without such a proof.
/// The proof file grows with the Work history, so a host decodes it once.
fn base_proof(works_path: &Path, base_hash: &str) -> Result<Option<Arc<ProjectedCloseEvents>>> {
    let proofs_path = workspace_close_projection_proofs_path(works_path);
    validate_workspace_local_close_path(&proofs_path)?;
    let Some(identity) = file_identity(&proofs_path)? else {
        return Ok(None);
    };
    if let Some(entry) = known(works_path) {
        let cached = lock(&entry);
        if let Some((_, events)) = cached
            .proof
            .as_ref()
            .filter(|(known, _)| cached.state.base_hash == base_hash && *known == identity)
        {
            return Ok(Some(Arc::clone(events)));
        }
    }
    let Some(proofs) = read_intake_snapshot_file(&proofs_path)? else {
        return Ok(None);
    };
    // Only the proof bound to these exact Works bytes can be extended.
    let Ok(Some(snapshot)) = close_projection_snapshot_for_hash(base_hash, &proofs) else {
        return Ok(None);
    };
    drop(proofs);
    let events = Arc::new(snapshot.events);
    if file_identity(&proofs_path)?.as_ref() == Some(&identity) {
        if let Some(entry) = known(works_path) {
            let mut cached = lock(&entry);
            if cached.state.base_hash == base_hash {
                cached.proof = Some((identity, Arc::clone(&events)));
            }
        }
    }
    Ok(Some(events))
}

fn work_item_needs_compaction(item: &WorkItem) -> bool {
    item.events.len() > MAX_INLINE_WORK_EVENTS
        || item.board_refs.len() > MAX_WORK_BOARD_REFS
        || item.agents.len() > MAX_WORK_AGENT_REFS
}

/// The files behind Works that this process could read.
#[derive(PartialEq, Eq)]
struct ReadableWorks {
    works: Option<FileIdentity>,
    detachments: Option<FileIdentity>,
    overlay: Option<FileIdentity>,
}

impl ReadableWorks {
    fn of(works_path: &Path) -> Result<Self> {
        Ok(Self {
            works: file_identity(works_path)?,
            detachments: file_identity(&container_detachments_path(works_path))?,
            overlay: file_identity(&overlay_path(works_path))?,
        })
    }
}

static READABLE_WORKS: Mutex<BTreeMap<PathBuf, ReadableWorks>> = Mutex::new(BTreeMap::new());

/// Fail when the logical Works beside `works_path` cannot be read. The files
/// are remembered, not the Works: a watcher asks this for every open project,
/// and only some of their histories fit into memory.
pub(super) fn ensure_readable(works_path: &Path) -> Result<()> {
    let readable = || {
        READABLE_WORKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let files = ReadableWorks::of(works_path)?;
    let overlay_only = match readable().get(works_path) {
        Some(known) if *known == files => return Ok(()),
        Some(known) => known.works == files.works && known.detachments == files.detachments,
        None => false,
    };
    if overlay_only {
        // The base was read before; an update only appends records to it.
        let overlay = read_overlay_bytes(works_path)?;
        let lines = overlay.as_deref().map(complete_lines).unwrap_or_default();
        parse_records(&overlay_path(works_path), lines)?;
    } else {
        logical_works(works_path)?;
    }
    if ReadableWorks::of(works_path)? == files {
        readable().insert(works_path.to_path_buf(), files);
    }
    Ok(())
}

/// The logical Works beside `works_path`. A reader without the Work lock can
/// meet a publication halfway; it reads again instead of failing.
pub(super) fn logical_works(works_path: &Path) -> Result<Option<LogicalWorks>> {
    let mut attempts = 0;
    loop {
        match snapshot(works_path) {
            Ok(snapshot) => {
                return snapshot
                    .map(|snapshot| resolve(works_path, snapshot))
                    .transpose()
            }
            Err(GwtError::WorkEventsIntakeSnapshotChanged) if attempts < 3 => attempts += 1,
            Err(error) => return Err(error),
        }
    }
}

/// The fingerprint of the logical Works, or `None` when the plain file hash
/// is that fingerprint and nothing here can spare reading the file.
///
/// Without an overlay this is the hash of `works.json`, so a transaction
/// marker written before the overlay existed still names the same state. An
/// unterminated overlay tail is not part of the state: the next append drops
/// it, and that must not look like a concurrent update.
pub(super) fn logical_fingerprint(works_path: &Path) -> Result<Option<String>> {
    let overlay = read_overlay_bytes(works_path)?;
    let lines = overlay.as_deref().map(complete_lines).unwrap_or_default();
    let cached_base = || -> Result<Option<String>> {
        if !reads_enabled() {
            return Ok(None);
        }
        let Some(works) = file_identity(works_path)? else {
            return Ok(None);
        };
        Ok(known(works_path).and_then(|entry| {
            let cached = lock(&entry);
            (cached.works == works).then(|| cached.state.base_hash.clone())
        }))
    };
    if lines.is_empty() {
        return Ok(cached_base()?.map(|base| format!("sha256:{base}")));
    }
    let base = match cached_base()? {
        Some(base) => base,
        None => match fs::read(works_path) {
            Ok(bytes) => close_projection_hash(&bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        },
    };
    let mut hasher = Sha256::new();
    hasher.update(base.as_bytes());
    hasher.update(b"\n");
    hasher.update(lines);
    Ok(Some(format!("sha256:{:x}", hasher.finalize())))
}

/// The indices in `next` of the Works it changed or added relative to
/// `previous`, ascending, or `None` when the difference is not a handful of
/// updates that leave every other Work as it was and in its order.
fn changed_work_items(
    previous: &WorkItemsProjection,
    next: &WorkItemsProjection,
) -> Option<Vec<usize>> {
    let known = previous
        .work_items
        .iter()
        .map(|item| (item.id.as_str(), item))
        .collect::<HashMap<_, _>>();
    if known.len() != previous.work_items.len() {
        // An upsert addresses a Work by id, so an id must name one row.
        return None;
    }
    let mut changed = Vec::new();
    let mut added = 0;
    let mut seen = HashSet::with_capacity(next.work_items.len());
    for (index, item) in next.work_items.iter().enumerate() {
        if !seen.insert(item.id.as_str()) {
            return None;
        }
        let old = known.get(item.id.as_str());
        if old.is_some_and(|old| *old == item) {
            continue;
        }
        if changed.len() == MAX_OVERLAY_UPSERTS {
            return None;
        }
        added += usize::from(old.is_none());
        changed.push(index);
    }
    if next.work_items.len() != previous.work_items.len() + added {
        return None;
    }
    let touched = changed
        .iter()
        .map(|index| next.work_items[*index].id.as_str())
        .collect::<HashSet<_>>();
    fn untouched<'a>(
        projection: &'a WorkItemsProjection,
        touched: &'a HashSet<&str>,
    ) -> impl Iterator<Item = &'a str> {
        projection
            .work_items
            .iter()
            .map(|item| item.id.as_str())
            .filter(|id| !touched.contains(id))
    }
    untouched(previous, &touched)
        .eq(untouched(next, &touched))
        .then_some(changed)
}

/// Describe `next` as a delta against the logical Works whose fingerprint is
/// `precondition`, for a transaction marker that must not carry the history.
pub(super) fn delta_for_marker(
    works_path: &Path,
    precondition: Option<&str>,
    next: &WorkItemsProjection,
) -> Result<Option<WorkItemsDelta>> {
    if !writes_enabled() || precondition.is_none() {
        return Ok(None);
    }
    let Some(state) = logical_works(works_path)? else {
        return Ok(None);
    };
    if logical_fingerprint(works_path)?.as_deref() != precondition {
        return Ok(None);
    }
    Ok(
        changed_work_items(&state.projection, next).map(|changed| WorkItemsDelta {
            updated_at: next.updated_at,
            upserts: changed
                .iter()
                .map(|index| next.work_items[*index].clone())
                .collect(),
            positions: changed,
        }),
    )
}

/// Rebuild the Works a marker delta describes. `None`: the logical Works are
/// no longer the ones the delta was taken against.
pub(super) fn materialize_delta(
    works_path: &Path,
    precondition: Option<&str>,
    delta: &WorkItemsDelta,
) -> Result<Option<WorkItemsProjection>> {
    if precondition.is_none() || logical_fingerprint_or_file(works_path)?.as_deref() != precondition
    {
        return Ok(None);
    }
    let Some(mut projection) = load_workspace_work_items_from_path(works_path)? else {
        return Ok(None);
    };
    delta.apply_to(&mut projection);
    Ok(Some(projection))
}

fn logical_fingerprint_or_file(works_path: &Path) -> Result<Option<String>> {
    workspace_state_file_fingerprint(works_path).map(Some)
}

/// Record `next` as an overlay record instead of publishing `works.json`.
///
/// `false`: the caller must publish the whole file. That is always correct;
/// this only spares the work when the update is small and its close proof can
/// be derived from the changed Works alone.
pub(super) fn try_append(works_path: &Path, next: &WorkItemsProjection) -> Result<bool> {
    if !writes_enabled() {
        return Ok(false);
    }
    let Some(state) = logical_works(works_path)? else {
        return Ok(false);
    };
    if state.records >= MAX_OVERLAY_RECORDS || state.overlay_len >= MAX_OVERLAY_BYTES {
        return Ok(false);
    }
    let Some(changed) = changed_work_items(&state.projection, next) else {
        return Ok(false);
    };
    if changed.is_empty() && state.projection.updated_at == next.updated_at {
        return Ok(true);
    }
    let previous = changed
        .iter()
        .filter_map(|index| {
            let id = &next.work_items[*index].id;
            state
                .projection
                .work_items
                .iter()
                .find(|item| item.id == *id)
        })
        .cloned()
        .collect::<Vec<_>>();
    // A stored Work that a read compacts carries accepted identities only its
    // stored form lists. The whole-file publication reads that form.
    if previous
        .iter()
        .any(|item| state.uncompacted.contains(&item.id))
    {
        return Ok(false);
    }
    let Some(base_proof) = base_proof(works_path, &state.base_hash)? else {
        return Ok(false);
    };

    let updated = WorkItemsProjection {
        updated_at: next.updated_at,
        work_items: changed
            .iter()
            .map(|index| next.work_items[*index].clone())
            .collect(),
    };
    let previous = WorkItemsProjection {
        updated_at: state.projection.updated_at,
        work_items: previous,
    };
    // The publication's own derivation, on the changed Works alone: every
    // step of it reads one Work and that Work's proof entry.
    let proof = CloseProjectionSnapshot {
        projection_hash: state.base_hash.clone(),
        events: updated
            .work_items
            .iter()
            .filter_map(|item| {
                let accepted = match state.proofs.get(&item.id) {
                    Some(replaced) => replaced.clone(),
                    None => base_proof.get(&item.id).cloned(),
                };
                Some((item.id.clone(), accepted?))
            })
            .collect(),
    };
    let replaced = ReplacedWorkItemsPublication::with_hash(
        state.base_hash.clone(),
        Some(previous),
        Some(proof),
    );
    let (mut accepted, promotable) =
        projected_close_events_for_publication(&updated, Some(&replaced), true)?;
    let base_appends = plan_close_proof_base(works_path, &mut accepted, promotable)?;

    let detachments = load_container_detachments(works_path)?;
    let mut stored = updated;
    remove_detached_containers(&mut stored, &detachments);
    stored.compact_inline_events();
    let record = OverlayRecord {
        version: OVERLAY_VERSION,
        base: state.base_hash,
        updated_at: next.updated_at,
        proofs: stored
            .work_items
            .iter()
            .map(|item| (item.id.clone(), accepted.remove(&item.id)))
            .collect(),
        upserts: stored.work_items,
        positions: changed,
    };
    let mut line = serde_json::to_vec(&record)
        .map_err(|error| GwtError::Other(format!("Work overlay json: {error}")))?;
    line.push(b'\n');

    // The record binds the base store, so the base store is durable first.
    for append in &base_appends {
        append_close_proof_base(append)?;
    }
    let path = overlay_path(works_path);
    validate_workspace_local_close_path(&path)?;
    repair_overlay_tail(&path)?;
    let created = !path.exists();
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    file.write_all(&line)?;
    sync_file(&file, &path)?;
    drop(file);
    if created {
        if let Some(parent) = path.parent() {
            sync_directory(parent)?;
        }
    }
    Ok(true)
}

/// Drop an append that never finished. A complete record is never touched.
fn repair_overlay_tail(path: &Path) -> Result<()> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let complete = complete_lines(&bytes).len() as u64;
    if complete == bytes.len() as u64 {
        return Ok(());
    }
    let file = fs::OpenOptions::new().write(true).open(path)?;
    file.set_len(complete)?;
    sync_file(&file, path)
}

#[cfg(test)]
#[path = "works_overlay_tests.rs"]
mod tests;
