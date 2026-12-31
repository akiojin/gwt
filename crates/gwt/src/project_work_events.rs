//! SPEC-2359 W-16 (FR-387/FR-388): project-level work events ingest
//! orchestrator.
//!
//! Collects legacy `.gwt/work/events.jsonl` and canonical immutable shards
//! below `.gwt/work/events/` from every reachable source —
//! local worktree filesystems (the base/main checkout included) and fetched
//! `origin/*` refs (checkout-free blob reads) — and funnels each through the
//! idempotent gwt-core intake into the home works projection. A fingerprint
//! cache (`work-events-intake/`) skips unchanged sources; deleting it is
//! always safe (dedup is event-id based, SC-260). After first validation,
//! immutable local shards and the frozen legacy logs use size/mtime/container
//! metadata to avoid payload I/O on the 30-second unchanged poll; metadata
//! changes force revalidation. A shard directory whose own mtime is unchanged
//! is not listed again: its previous scan is reused from a process-wide memo
//! or a per-worktree bucket snapshot on disk (#8121). The intake cache is
//! kept per source group — one per worktree, one per origin ref — so a group
//! whose snapshot (worktree metadata digest, ref commit) is unchanged is
//! neither re-derived nor rewritten (#4397).
//!
//! Git blob contents are OID-deduplicated and read in one `cat-file --batch`;
//! tree enumeration is checkout-free and unique-commit deduplicated. Callers
//! run this off the UI thread.

#[cfg(any(target_os = "macos", all(test, unix)))]
mod folder_listing;
mod incremental;
mod local_payloads;
pub mod store_watch;
mod surviving_copies;

use local_payloads::{FileIdentities, LocalPayloadBuilder, LocalPayloads};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use surviving_copies::SurvivingCopies;

use gwt_core::work_events_intake::{
    content_fingerprint, ingest_work_event_sources_with_local_path,
    rebuild_work_events_with_publication_retries, work_events_intake_group_of,
    SharedWorkEventsSource, WorkEventsIntakeStore,
};

#[cfg(test)]
use gwt_core::work_events_intake::{
    ingest_work_events_content, load_work_events_intake_state, save_work_events_intake_state,
};
use gwt_core::work_history::EntryId;
use gwt_core::workspace_projection::WorkspaceExecutionContainerRef;
use sha2::{Digest, Sha256};

fn workspace_state_load_error(
    project_root: &Path,
    error: gwt_core::error::GwtError,
) -> gwt_core::WorkspaceStateLoadError {
    match error {
        gwt_core::error::GwtError::WorkspaceStateLoad(error) => error,
        error => gwt_core::WorkspaceStateLoadError {
            path: gwt_core::paths::gwt_workspace_projection_path_for_repo_path(project_root),
            kind: gwt_core::WorkspaceStateLoadErrorKind::Io,
            message: error.to_string(),
        },
    }
}

/// Where one ingested chunk of content came from (cache key prefix).
const SOURCE_WORKTREE: &str = "worktree:";
const SOURCE_REF: &str = "ref:";
/// The events that recovery moved out of the worktrees (Issue #8302).
const SOURCE_RECOVERED: &str = "recovered:events";
const SOURCE_LOCAL_LIFECYCLE: &str = "local-lifecycle:";
const SOURCE_LIST: &str = "source-list:v1";

/// Bump this when projection-time source metadata changes. Older cache entries
/// used only the raw content/blob fingerprint, which would skip the repair pass.
/// The fold rules count too: v13 no longer closes a Work by a PR record (#9838).
const SOURCE_CONTEXT_FINGERPRINT_VERSION: &str =
    "source-context-v13-pr-records-close-no-work";

/// Tree path of the persistent core inside a worktree / commit.
const EVENTS_TREE_PATH: &str = ".gwt/work/events.jsonl";
const EVENTS_TREE_DIR: &str = ".gwt/work/events";

#[derive(Debug, Clone, Copy)]
enum WorkEventsSourceKind {
    Legacy,
    Shard,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkEventsIngestSummary {
    /// A canonical read failure that could not be recovered from complete sources.
    pub load_error: Option<gwt_core::WorkspaceStateLoadError>,
    /// Sources whose content was read and offered to the intake.
    pub sources_ingested: usize,
    /// Sources skipped because their fingerprint was already current.
    pub sources_skipped: usize,
    /// Events applied across all ingested sources.
    pub events_applied: usize,
    /// The projection was rebuilt with the current fold semantics.
    pub projection_rebuilt: bool,
    /// Source fingerprints derived this pass: only groups whose snapshot
    /// changed, every group on a rebuild or a migration (#4397).
    pub sources_rederived: usize,
    /// Fingerprints the intake state holds after this pass.
    pub state_sources: usize,
    /// Bytes the intake state occupies on disk after this pass.
    pub state_bytes: u64,
    /// Bytes this pass wrote to the intake state.
    pub state_bytes_written: u64,
    /// Why this pass demanded a full rebuild, whether or not it then ran.
    pub rebuild_trigger: Option<WorkEventsRebuildTrigger>,
    /// A rebuild published its loaded sources onto Works state that a
    /// concurrent writer produced while they loaded.
    pub republished_after_conflict: bool,
    /// The pass published what it had read by its limit; the next one goes on.
    pub unfinished: bool,
}

impl WorkEventsIngestSummary {
    pub fn changed(&self) -> bool {
        self.events_applied > 0 || self.projection_rebuilt
    }

    /// Keep the first condition: later ones are found while already rebuilding.
    fn note_rebuild_trigger(&mut self, cause: WorkEventsRebuildCause, group: Option<&str>) {
        if self.rebuild_trigger.is_some() {
            return;
        }
        tracing::info!(
            cause = cause.as_str(),
            group = group.unwrap_or(""),
            "work events ingest: full rebuild required"
        );
        self.rebuild_trigger = Some(WorkEventsRebuildTrigger {
            cause,
            group: group.map(str::to_owned),
        });
    }
}

/// The condition that turned an incremental ingest into a full rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkEventsRebuildCause {
    ExplicitRepair,
    ProjectionMissing,
    ProjectionUnreadable,
    CloseProofMismatch,
    ProjectionVersion,
    /// A held source of a present worktree changed or disappeared.
    WorktreeSourceChanged,
    /// A worktree that held sources is gone.
    WorktreeVanished,
    /// An origin ref that held sources is gone.
    RefVanished,
    /// A held source of a present origin ref changed or disappeared.
    RefSourceChanged,
}

impl WorkEventsRebuildCause {
    /// Stable name used in the log line and the perf metric target.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitRepair => "explicit_repair",
            Self::ProjectionMissing => "projection_missing",
            Self::ProjectionUnreadable => "projection_unreadable",
            Self::CloseProofMismatch => "close_proof_mismatch",
            Self::ProjectionVersion => "projection_version",
            Self::WorktreeSourceChanged => "worktree_source_changed",
            Self::WorktreeVanished => "worktree_vanished",
            Self::RefVanished => "ref_vanished",
            Self::RefSourceChanged => "ref_source_changed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkEventsRebuildTrigger {
    pub cause: WorkEventsRebuildCause,
    /// The worktree or ref source group that changed, when one did.
    pub group: Option<String>,
}

#[derive(Debug)]
struct PendingWorkEventsSource {
    key: SourceKey,
    fingerprint: [u8; 32],
    content: Arc<str>,
    container: Option<Arc<WorkspaceExecutionContainerRef>>,
    reload: ReloadProof,
}

/// Local metadata is the ordinary incremental key. During normal rebuilds
/// the same fixed-size slot can hold the identity of the file we actually read.
#[derive(Debug, Clone, Copy)]
enum ReloadProof {
    Git,
    SourceMetadata,
    FileIdentity,
}

/// The same event shard appears in many worktree/ref groups. Keep the exact
/// group and suffix independently so those aliases can share their text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SourceKey {
    group: Arc<str>,
    suffix: Arc<str>,
}

impl SourceKey {
    fn capture(key: &str, parts: &mut HashSet<Arc<str>>) -> Self {
        let (group, suffix) = Self::split(key).expect("generated Work source key has its group");
        let mut intern = |part: &str| {
            if let Some(existing) = parts.get(part) {
                return Arc::clone(existing);
            }
            let shared: Arc<str> = Arc::from(part);
            parts.insert(Arc::clone(&shared));
            shared
        };
        Self {
            group: intern(group),
            suffix: intern(suffix),
        }
    }

    fn split(key: &str) -> Option<(&str, &str)> {
        let group = source_group(key);
        Some((group, key.strip_prefix(group)?))
    }

    fn parts(&self) -> (&str, &str) {
        (&self.group, &self.suffix)
    }

    fn restore(&self) -> String {
        let mut key = String::with_capacity(self.group.len() + self.suffix.len());
        key.push_str(&self.group);
        key.push_str(&self.suffix);
        key
    }
}

/// Only freshly derived SHA-256 values enter this representation. Persisted
/// fingerprints remain arbitrary strings at the existing store boundary.
fn compact_source_fingerprint(fingerprint: &str) -> [u8; 32] {
    let mut bytes = [0; 32];
    hex::decode_to_slice(fingerprint, &mut bytes).expect("derived source fingerprint is SHA-256");
    bytes
}

fn restore_source_fingerprint(fingerprint: &[u8; 32]) -> String {
    hex::encode(fingerprint)
}

fn source_fingerprint_matches(fingerprint: &[u8; 32], stored: &str) -> bool {
    let mut encoded = [0; 64];
    hex::encode_to_slice(fingerprint, &mut encoded).expect("SHA-256 hex buffer has fixed size");
    stored.as_bytes() == encoded
}

type SourceFingerprints = Vec<(SourceKey, [u8; 32])>;
type ReloadedWorkEventsSources = (Vec<SharedWorkEventsSource>, SourceFingerprints);

#[cfg(test)]
thread_local! {
    static AFTER_REBUILD_SOURCES_LOADED: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static REBUILD_PUBLICATION_RETRIES_OVERRIDE: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    /// Issue #5208: every payload read of a work event source on this thread,
    /// so a test can prove a rebuild does not re-read unchanged sources.
    static WORK_EVENT_SOURCE_READS: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static MATERIALIZED_LOCAL_SOURCES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static GROUP_HEADER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static WORK_EVENT_BUCKET_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static WORK_EVENT_SHARD_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static WORK_EVENT_SHARD_STATS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
struct LocalSourceContents {
    by_digest: HashMap<String, Arc<str>>,
    // A shard name hashes its event id. Two worktrees may have different
    // payloads for that id, so a hit always requires exact byte equality.
    by_shard: HashMap<String, Arc<str>>,
}

#[cfg(test)]
fn read_shared_work_event_source(
    path: &Path,
    kind: WorkEventsSourceKind,
    cache: &mut LocalSourceContents,
) -> gwt_core::Result<Arc<str>> {
    read_local_work_event_source(path, kind, cache, None).map(|(content, _)| content)
}

fn read_local_work_event_source(
    path: &Path,
    kind: WorkEventsSourceKind,
    cache: &mut LocalSourceContents,
    observation: Option<local_payloads::IdentityObservation>,
) -> gwt_core::Result<(Arc<str>, Option<[u8; 32]>)> {
    #[cfg(test)]
    WORK_EVENT_SOURCE_READS.with(|reads| reads.borrow_mut().push(path.to_path_buf()));
    let (bytes, identity) = local_payloads::read_bytes(path, observation)?;
    let shard = match kind {
        WorkEventsSourceKind::Legacy => None,
        WorkEventsSourceKind::Shard => {
            let hash = work_event_shard_path_hash(path)?;
            if let Some(previous) = cache.by_shard.get(hash) {
                if previous.as_bytes() == bytes {
                    return Ok((Arc::clone(previous), identity));
                }
            }
            validate_work_event_shard_payload(path, hash, &bytes)?;
            Some(hash)
        }
    };
    let content = std::str::from_utf8(&bytes).map_err(|error| {
        gwt_core::GwtError::Other(format!(
            "work event source {} is not UTF-8: {error}",
            path.display()
        ))
    })?;
    let entry = cache.by_digest.entry(content_fingerprint(content));
    let content = match entry {
        std::collections::hash_map::Entry::Occupied(entry) if entry.get().as_ref() == content => {
            Arc::clone(entry.get())
        }
        entry => {
            let owned: Arc<str> = Arc::from(content);
            entry.insert_entry(Arc::clone(&owned));
            owned
        }
    };
    if let Some(hash) = shard {
        cache.by_shard.insert(hash.to_owned(), Arc::clone(&content));
    }
    Ok((content, identity))
}

fn shared_ref_source_content<F>(
    cache: &mut HashMap<(String, String), Result<Arc<str>, String>>,
    oid: &str,
    path: &str,
    kind: WorkEventsSourceKind,
    bytes: &[u8],
    validate_shard: F,
) -> gwt_core::Result<Arc<str>>
where
    F: FnOnce(&Path, &[u8]) -> gwt_core::Result<()>,
{
    let key = (oid.to_string(), path.to_string());
    if let Some(result) = cache.get(&key) {
        return result
            .as_ref()
            .map(Arc::clone)
            .map_err(|error| gwt_core::GwtError::Other(error.clone()));
    }
    let result = (|| {
        if matches!(kind, WorkEventsSourceKind::Shard) {
            validate_shard(Path::new(path), bytes).map_err(|error| error.to_string())?;
        }
        std::str::from_utf8(bytes)
            .map(Arc::<str>::from)
            .map_err(|error| format!("work event source {path} is not UTF-8: {error}"))
    })();
    cache.insert(key, result.clone());
    result.map_err(gwt_core::GwtError::Other)
}

fn pending_ref_source(
    scan: &RefScan,
    blob: &gwt_git::blob::WorkEventBlob,
    kind: WorkEventsSourceKind,
    key: &str,
    by_oid_path: &mut HashMap<(String, String), Result<Arc<str>, String>>,
    parts: &mut HashSet<Arc<str>>,
) -> gwt_core::Result<PendingWorkEventsSource> {
    let bytes = blob.content.as_deref().ok_or_else(|| {
        gwt_core::GwtError::Other(format!("missing selected Work event blob {}", blob.oid))
    })?;
    let content = shared_ref_source_content(
        by_oid_path,
        &blob.oid,
        &blob.path,
        kind,
        bytes,
        validate_work_event_shard,
    )?;
    Ok(PendingWorkEventsSource {
        key: SourceKey::capture(key, parts),
        fingerprint: compact_source_fingerprint_in_context(&blob.oid, &scan.context),
        content,
        container: scan.container.clone(),
        reload: ReloadProof::Git,
    })
}

fn validate_work_event_shard(path: &Path, content: &[u8]) -> gwt_core::Result<()> {
    validate_work_event_shard_payload(path, work_event_shard_path_hash(path)?, content)
}

fn work_event_shard_path_hash(path: &Path) -> gwt_core::Result<&str> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            gwt_core::GwtError::Other(format!(
                "work event shard has an invalid filename: {}",
                path.display()
            ))
        })?;
    let Some(hash) = name.strip_suffix(".jsonl") else {
        return Err(gwt_core::GwtError::Other(format!(
            "work event shard has an invalid filename: {}",
            path.display()
        )));
    };
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(gwt_core::GwtError::Other(format!(
            "work event shard has an invalid filename: {}",
            path.display()
        )));
    }
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    let grandparent = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    match (parent, grandparent) {
        (Some("events"), _) => {}
        (Some(bucket), Some("events")) if bucket == &hash[..2] => {}
        (Some(bucket), Some("events")) => {
            return Err(gwt_core::GwtError::Other(format!(
                "work event shard bucket {bucket} does not match digest {}: {}",
                &hash[..2],
                path.display()
            )))
        }
        _ => {
            return Err(gwt_core::GwtError::Other(format!(
                "work event shard is outside the canonical or legacy event store layout: {}",
                path.display()
            )))
        }
    }
    Ok(hash)
}

fn validate_work_event_shard_payload(
    path: &Path,
    hash: &str,
    content: &[u8],
) -> gwt_core::Result<()> {
    if content.last() != Some(&b'\n') || content.iter().filter(|byte| **byte == b'\n').count() != 1
    {
        return Err(gwt_core::GwtError::Other(format!(
            "work event shard must contain exactly one newline-terminated event: {}",
            path.display()
        )));
    }
    let payload = &content[..content.len() - 1];
    use gwt_core::workspace_projection::{
        decode_workspace_work_event_line, DecodedWorkspaceWorkEvent,
    };
    #[cfg(test)]
    WORK_EVENT_SHARD_DECODES.with(|count| count.set(count.get() + 1));
    let decoded = decode_workspace_work_event_line(payload).map_err(|error| {
        gwt_core::GwtError::Other(format!(
            "work event shard has an incompatible event schema {}: {error}",
            path.display()
        ))
    })?;
    let id = match decoded {
        DecodedWorkspaceWorkEvent::Known(event) => event.id,
        DecodedWorkspaceWorkEvent::Opaque => {
            // The compatible decoder validated the id but preserves no fields
            // for unknown kinds. Keep accepting these records for later readers.
            let event: serde_json::Value = serde_json::from_slice(payload)
                .map_err(|error| gwt_core::GwtError::Other(error.to_string()))?;
            event
                .get("id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    gwt_core::GwtError::Other(format!(
                        "work event shard payload has no string id: {}",
                        path.display()
                    ))
                })?
                .to_owned()
        }
    };
    let expected = format!("{:x}", Sha256::digest(id.as_bytes()));
    if hash != expected {
        return Err(gwt_core::GwtError::Other(format!(
            "work event shard filename does not match payload id: {}",
            path.display()
        )));
    }
    Ok(())
}

fn work_event_source_kind_for_ref_path(path: &str) -> gwt_core::Result<WorkEventsSourceKind> {
    if path == EVENTS_TREE_PATH {
        return Ok(WorkEventsSourceKind::Legacy);
    }
    let relative = path
        .strip_prefix(&format!("{EVENTS_TREE_DIR}/"))
        .ok_or_else(|| {
            gwt_core::GwtError::Other(format!(
                "work event source is outside {EVENTS_TREE_DIR}: {path}"
            ))
        })?;
    let parts = relative.split('/').collect::<Vec<_>>();
    let valid_flat = parts.len() == 1;
    let valid_bucketed = parts.len() == 2
        && parts[0].len() == 2
        && parts[0]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid_flat && !valid_bucketed {
        return Err(gwt_core::GwtError::Other(format!(
            "work event shard has an unsupported nesting layout: {path}"
        )));
    }
    Ok(WorkEventsSourceKind::Shard)
}

/// The local side of one rebuild's post-capture scan.
struct LocalRebuildFold<'a> {
    /// The snapshot the intake store holds per group. A group is replayed only
    /// while the store, the payload file and the live directory stamps agree
    /// on it.
    stored_snapshots: &'a HashMap<String, String>,
    /// The snapshot of every worktree group the scan folded.
    snapshots: BTreeMap<String, String>,
    /// Groups folded from their stored payloads, with their source counts.
    /// Their stored fingerprints already describe what was folded.
    replayed: BTreeMap<String, usize>,
}

fn load_pending_sources_for_rebuild(
    pending_sources: Vec<PendingWorkEventsSource>,
    worktree_entries: &[crate::worktree_inventory::WorktreeEntry],
    shard_snapshots_dir: Option<&Path>,
    source_key_parts: &mut HashSet<Arc<str>>,
    corpus: Option<&LocalPayloads>,
    mut new_corpus: Option<&mut LocalPayloadBuilder>,
    local: &mut LocalRebuildFold<'_>,
) -> gwt_core::Result<ReloadedWorkEventsSources> {
    let mut contents = Vec::with_capacity(pending_sources.len());
    let mut fingerprints = Vec::with_capacity(pending_sources.len());
    let mut prelock_reads = HashMap::new();
    let mut shared_content = LocalSourceContents::default();
    let mut seeded_allocations = HashSet::new();
    for source in pending_sources {
        // Discovery already shares validated Git blobs across refs. Hash each
        // existing allocation once; distinct allocations still use the digest
        // and the reload path still compares bytes before sharing.
        if seeded_allocations.insert(Arc::as_ptr(&source.content).cast::<u8>()) {
            shared_content
                .by_digest
                .entry(content_fingerprint(&source.content))
                .or_insert_with(|| Arc::clone(&source.content));
        }
        if !matches!(source.reload, ReloadProof::Git) {
            prelock_reads.insert(
                source.key,
                (source.reload, source.fingerprint, source.content),
            );
            continue;
        }
        contents.push(SharedWorkEventsSource::with_shared_container(
            source.content,
            source.container,
        ));
        fingerprints.push((source.key, source.fingerprint));
    }

    // Issue #5208: reuse the discovery pass's validated content whenever the
    // lock-free re-scan observes the same
    // key and size/mtime/container fingerprint — the same identity the
    // incremental poll already trusts — and read only new or changed sources.
    // Re-scan the already enumerated worktree roots after the authoritative
    // snapshot is captured. This catches an immutable shard published between
    // the initial source scan and intake without paying for a second
    // `git worktree list` process.
    //
    // Finding 60 option 2 (#8121): one changed or vanished group used to make
    // this scan list and stat every shard of every other worktree (6 million
    // on a fleet checkout, minutes of the rebuild). A group nobody touched is
    // now folded from its stored payloads on the evidence an incremental pass
    // already accepts to skip it: the store, the payload file and the sidecar
    // record name one snapshot, and every directory stamp behind that record
    // stands still. Its file-identity digest is carried over unchanged, so the
    // next scan that does list the group still authenticates every file.
    let replayable = corpus.filter(|_| new_corpus.is_some()).map(|corpus| {
        local
            .stored_snapshots
            .iter()
            .filter(|(name, snapshot)| corpus.recorded(name, snapshot).is_some())
            .map(|(name, snapshot)| (name.clone(), snapshot.clone()))
            .collect::<HashMap<_, _>>()
    });
    let replay_lookup = std::cell::Cell::new(replayable.as_ref().map(VerifiedGroupLookup::Intake));
    for entry in worktree_entries {
        let Some(group) =
            scan_worktree_entry(entry, shard_snapshots_dir, Some(&replay_lookup), None)?
                .into_group()
        else {
            continue;
        };
        if group.verified_snapshot {
            let replay = corpus.and_then(|corpus| corpus.recorded(&group.name, &group.snapshot));
            let (Some((identity, payloads)), Some(builder)) = (replay, new_corpus.as_deref_mut())
            else {
                return Err(gwt_core::GwtError::Other(format!(
                    "work event group replay lost its stored payloads: {}",
                    group.name
                )));
            };
            let container = worktree_container(entry);
            let mut ordinals = Some(Vec::with_capacity(group.source_count));
            let before = contents.len();
            for content in payloads {
                if let Some(ids) = ordinals.as_mut() {
                    match builder.ordinal(&content) {
                        Some(id) => ids.push(id),
                        None => ordinals = None,
                    }
                }
                contents.push(SharedWorkEventsSource::with_shared_container(
                    content,
                    container.clone(),
                ));
            }
            if contents.len() - before != group.source_count {
                return Err(gwt_core::GwtError::Other(format!(
                    "work event group replay does not match its recorded source count: {}",
                    group.name
                )));
            }
            if let Some(ordinals) = ordinals {
                builder.record(
                    group.name.clone(),
                    group.snapshot.clone(),
                    *identity,
                    ordinals,
                );
            }
            local.snapshots.insert(group.name.clone(), group.snapshot);
            local.replayed.insert(group.name, group.source_count);
            continue;
        }
        let identities = new_corpus
            .as_ref()
            .and_then(|_| FileIdentities::capture(&group));
        let mut witnessed = identities
            .as_ref()
            .and_then(|ids| corpus?.matching(&group, &ids.digest));
        let mut ordinals = identities
            .as_ref()
            .map(|_| Vec::with_capacity(group.sources.len()));
        for (index, (source, source_key)) in group.sources.into_iter().enumerate() {
            let identity = identities.as_ref().map(|ids| ids.files[index]);
            let saved = witnessed.as_mut().and_then(Iterator::next);
            let fingerprint =
                compact_source_fingerprint_in_context(&source.metadata, &group.context);
            let key = SourceKey::capture(&source_key, source_key_parts);
            let cached = prelock_reads
                .remove(&key)
                .and_then(|(proof, previous, content)| match proof {
                    ReloadProof::FileIdentity if Some(previous) == identity => Some(content),
                    // This is the existing recovery/migration path. An identity-free
                    // discovery read can never seed or authenticate a durable payload.
                    ReloadProof::SourceMetadata
                        if new_corpus.is_none() && previous == fingerprint =>
                    {
                        Some(content)
                    }
                    _ => None,
                });
            let content = match saved.or(cached) {
                Some(content) => content,
                None => {
                    let (content, actual) = read_local_work_event_source(
                        &source.events_path,
                        source.kind,
                        &mut shared_content,
                        identity.map(|_| local_payloads::IdentityObservation::AfterRead),
                    )?;
                    if actual != identity {
                        return Err(gwt_core::GwtError::Other(format!(
                            "work event source changed during the rebuild: {}",
                            source.events_path.display()
                        )));
                    }
                    content
                }
            };
            if let (Some(builder), Some(ids)) = (new_corpus.as_deref_mut(), ordinals.as_mut()) {
                if let Some(id) = builder.ordinal(&content) {
                    ids.push(id);
                } else {
                    // The packed format cannot represent this many distinct
                    // allocations. Intake itself remains authoritative.
                    ordinals = None;
                }
            }
            fingerprints.push((key, fingerprint));
            contents.push(SharedWorkEventsSource::with_shared_container(
                content,
                source.container,
            ));
        }
        // Only a complete second scan reaches this point. Its snapshot
        // describes precisely the local sources returned for publication.
        local
            .snapshots
            .insert(group.name.clone(), group.snapshot.clone());
        if let (Some(builder), Some(ordinals), Some(identities)) =
            (new_corpus.as_deref_mut(), ordinals, identities)
        {
            builder.record(group.name, group.snapshot, identities.digest, ordinals);
        }
    }
    Ok((contents, fingerprints))
}

/// Explicit repair may extend an ingested home close log, but its recorded
/// prefix must end at a complete newline-delimited record. Hash each byte once
/// while searching, then confirm a matching prefix with the canonical API.
fn recorded_close_prefix_matches(store: &WorkEventsIntakeStore, key: &str, path: &Path) -> bool {
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    let mut digest = Sha256::new();
    let mut consumed = 0;
    for (newline, _) in content.match_indices('\n') {
        let end = newline + 1;
        digest.update(&content.as_bytes()[consumed..end]);
        consumed = end;
        if store.is_current(key, &format!("{:x}", digest.clone().finalize()))
            && store.is_current(key, &content_fingerprint(&content[..end]))
        {
            return true;
        }
    }
    false
}

fn rebuild_publication_retries() -> usize {
    #[cfg(test)]
    if let Some(retries) = REBUILD_PUBLICATION_RETRIES_OVERRIDE.with(std::cell::Cell::get) {
        return retries;
    }
    gwt_core::work_events_intake::REBUILD_PUBLICATION_RETRIES
}

/// Paths-injected ingest (#3022): all writes go to `work_items_path` /
/// `state_path`. Source discovery/read failures are logged and skipped during
/// incremental intake. An authoritative rebuild is deferred unless every
/// discovered source was readable, so a partial snapshot cannot erase history.
#[cfg(test)]
pub fn ingest_project_work_events_paths(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
) -> WorkEventsIngestSummary {
    ingest_project_work_events_paths_with_inventory(project_root, work_items_path, state_path, None)
}

/// Issue #4378 AC-1: `inventory` is a worktree listing the caller already
/// holds (startup lists once and shares it); `None` lists the worktrees here.
pub fn ingest_project_work_events_paths_with_inventory(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    inventory: Option<&[crate::worktree_inventory::WorktreeEntry]>,
) -> WorkEventsIngestSummary {
    let started = std::time::Instant::now();
    let mut summary = ingest_project_work_events_paths_inner(
        project_root,
        work_items_path,
        state_path,
        inventory,
        || {},
        |_| {},
        None,
    );
    if summary.republished_after_conflict {
        // The republished sources were read before the winning writer. An
        // event it stored after its source was read is absent from Works now,
        // and nothing schedules another pass, so read what was added here. The
        // rebuild recorded exactly the snapshots it folded, which makes this
        // pass incremental. A fresh listing covers a worktree created meanwhile.
        let follow_up = ingest_project_work_events_paths_inner(
            project_root,
            work_items_path,
            state_path,
            None,
            || {},
            |_| {},
            None,
        );
        summary = WorkEventsIngestSummary {
            load_error: follow_up.load_error,
            sources_ingested: summary.sources_ingested + follow_up.sources_ingested,
            sources_skipped: summary.sources_skipped + follow_up.sources_skipped,
            events_applied: summary.events_applied + follow_up.events_applied,
            projection_rebuilt: true,
            sources_rederived: summary.sources_rederived + follow_up.sources_rederived,
            state_sources: follow_up.state_sources,
            state_bytes: follow_up.state_bytes,
            state_bytes_written: summary.state_bytes_written + follow_up.state_bytes_written,
            // The condition that demanded the rebuild, not the follow-up's.
            rebuild_trigger: summary.rebuild_trigger.clone(),
            republished_after_conflict: true,
            unfinished: false,
        };
    }
    record_ingest_perf(&summary, started.elapsed());
    summary
}

/// Take the Work history in with the engine `[work_history]` names.
pub fn ingest_project_work_events(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    inventory: Option<&[crate::worktree_inventory::WorktreeEntry]>,
    engine: gwt_config::WorkHistoryEngine,
) -> WorkEventsIngestSummary {
    let complete = || {
        ingest_project_work_events_paths_with_inventory(
            project_root,
            work_items_path,
            state_path,
            inventory,
        )
    };
    if engine == gwt_config::WorkHistoryEngine::Full {
        return complete();
    }
    let started = std::time::Instant::now();
    let pass = || {
        incremental::ingest(
            project_root,
            work_items_path,
            state_path,
            inventory,
            incremental::PASS_LIMIT,
        )
    };
    let mut outcome = pass();
    if matches!(&outcome, Ok(incremental::Outcome::NeedsRecovery)) {
        // The recovery folds what the sources still hold; the pass after it
        // adds what only the corpus does.
        let recovered = complete();
        if recovered.load_error.is_some() {
            return recovered;
        }
        outcome = pass().map(|outcome| match outcome {
            incremental::Outcome::Done(summary) => {
                incremental::Outcome::Done(WorkEventsIngestSummary {
                    projection_rebuilt: true,
                    rebuild_trigger: recovered.rebuild_trigger.clone(),
                    events_applied: summary.events_applied + recovered.events_applied,
                    ..summary
                })
            }
            incremental::Outcome::NeedsRecovery => incremental::Outcome::Done(recovered.clone()),
        });
    }
    let summary = match outcome {
        Ok(incremental::Outcome::Done(summary)) => summary,
        Ok(incremental::Outcome::NeedsRecovery) => WorkEventsIngestSummary::default(),
        Err(gwt_core::error::GwtError::WorkspaceStateLoad(error)) => WorkEventsIngestSummary {
            load_error: Some(error),
            ..WorkEventsIngestSummary::default()
        },
        Err(error) => {
            tracing::warn!(%error, "work history: pass failed; the next one starts over");
            WorkEventsIngestSummary::default()
        }
    };
    record_ingest_perf(&summary, started.elapsed());
    summary
}

#[derive(Clone, Copy)]
struct CloseProofRepair<'a> {
    work_id: &'a str,
    validate_candidate:
        &'a dyn Fn(&gwt_core::workspace_projection::WorkItemsProjection) -> gwt_core::Result<()>,
    before_publication: &'a dyn Fn() -> gwt_core::Result<()>,
    failure: &'a std::cell::RefCell<Option<String>>,
}

/// Reuse the complete inventory without weakening automatic intake. The caller
/// holds the exact owner/Session leases and supplies the final Work-lock check.
pub(crate) fn repair_project_work_events_paths(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    work_id: &str,
    validate_candidate: &dyn Fn(
        &gwt_core::workspace_projection::WorkItemsProjection,
    ) -> gwt_core::Result<()>,
    before_publication: &dyn Fn() -> gwt_core::Result<()>,
) -> gwt_core::Result<WorkEventsIngestSummary> {
    let failure = std::cell::RefCell::new(None);
    let summary = ingest_project_work_events_paths_inner(
        project_root,
        work_items_path,
        state_path,
        None,
        || {},
        |_| {},
        Some(CloseProofRepair {
            work_id,
            validate_candidate,
            before_publication,
            failure: &failure,
        }),
    );
    if summary.projection_rebuilt {
        return Ok(summary);
    }
    Err(summary.load_error.map_or_else(
        || {
            gwt_core::GwtError::Other(failure.into_inner().unwrap_or_else(|| {
                "close proof repair refused: complete readable, unchanged Work event sources are required; inspect source discovery diagnostics and retry".into()
            }))
        },
        gwt_core::GwtError::WorkspaceStateLoad,
    ))
}

/// Issue #4397 AC-4: the route total plus what the pass cost the intake state.
fn record_ingest_perf(summary: &WorkEventsIngestSummary, elapsed: std::time::Duration) {
    use crate::perf::{global, PerfRoute, PerfUnit};

    global::record_route(PerfRoute::WorkEventsIngest, elapsed);
    for (metric, value, unit) in [
        (
            "state_sources",
            summary.state_sources as f64,
            PerfUnit::Count,
        ),
        ("state_bytes", summary.state_bytes as f64, PerfUnit::Bytes),
        (
            "sources_rederived",
            summary.sources_rederived as f64,
            PerfUnit::Count,
        ),
        (
            "state_bytes_written",
            summary.state_bytes_written as f64,
            PerfUnit::Bytes,
        ),
    ] {
        global::record_route_metric(PerfRoute::WorkEventsIngest, metric, value, unit);
    }
    if let Some(trigger) = summary.rebuild_trigger.as_ref() {
        global::record_route_metric(
            PerfRoute::WorkEventsIngest,
            &format!("rebuild_trigger.{}", trigger.cause.as_str()),
            1.0,
            PerfUnit::Count,
        );
    }
}

#[cfg(test)]
fn ingest_project_work_events_paths_with_before_intake<F>(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    before_intake: F,
) -> WorkEventsIngestSummary
where
    F: FnOnce(),
{
    ingest_project_work_events_paths_inner(
        project_root,
        work_items_path,
        state_path,
        None,
        before_intake,
        |_| {},
        None,
    )
}

#[cfg(test)]
fn ingest_project_work_events_paths_with_source_read_hook<R>(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    before_source_read: R,
) -> WorkEventsIngestSummary
where
    R: FnMut(&Path),
{
    ingest_project_work_events_paths_inner(
        project_root,
        work_items_path,
        state_path,
        None,
        || {},
        before_source_read,
        None,
    )
}

fn ingest_project_work_events_paths_inner<F, R>(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    inventory: Option<&[crate::worktree_inventory::WorktreeEntry]>,
    before_intake: F,
    mut before_source_read: R,
    repair: Option<CloseProofRepair<'_>>,
) -> WorkEventsIngestSummary
where
    F: FnOnce(),
    R: FnMut(&Path),
{
    let mut phases =
        crate::perf::global::RoutePhaseClock::start(crate::perf::PerfRoute::WorkEventsIngest);
    // Issue #8111 AC-1: how much of this pass was Work projection I/O.
    let _projection_io =
        crate::perf::ProjectionIoPhases::for_route(crate::perf::PerfRoute::WorkEventsIngest);
    let mut summary = WorkEventsIngestSummary::default();
    // Current and Works form one startup admission boundary. A failed Current
    // read must not let the subsequent ingest/reconcile create an empty Work.
    if let Err(error) = gwt_core::workspace_projection::load_workspace_projection_from_path(
        &work_items_path.with_file_name("current.json"),
    ) {
        summary.load_error = Some(workspace_state_load_error(project_root, error));
        return summary;
    }
    let mut store = WorkEventsIntakeStore::open(state_path);
    let mut retired = RetiredSources::load(state_path);
    summary.state_sources = store.source_count();
    summary.state_bytes = store.stored_bytes();
    phases.mark("state_load");
    if repair.is_some() {
        summary.note_rebuild_trigger(WorkEventsRebuildCause::ExplicitRepair, None);
    }
    let projection_requires_rebuild =
        match gwt_core::workspace_projection::load_workspace_work_items_from_path(work_items_path) {
            Ok(Some(_)) => {
                let close_path = work_items_path.with_file_name("work-events-closed.jsonl");
                match gwt_core::workspace_projection::workspace_close_projection_needs_rebuild(
                    work_items_path,
                    &close_path,
                ) {
                    Ok(false) => false,
                    Ok(true) => {
                        summary.load_error = Some(gwt_core::WorkspaceStateLoadError {
                            path: work_items_path.with_extension("close-proofs.json"),
                            kind: gwt_core::WorkspaceStateLoadErrorKind::Malformed,
                            message:
                                "close projection proof requires a complete Work event rebuild"
                                    .into(),
                        });
                        summary
                            .note_rebuild_trigger(WorkEventsRebuildCause::CloseProofMismatch, None);
                        true
                    }
                    Err(error) => {
                        summary.load_error = Some(workspace_state_load_error(project_root, error));
                        return summary;
                    }
                }
            }
            Ok(None) => {
                summary.note_rebuild_trigger(WorkEventsRebuildCause::ProjectionMissing, None);
                true
            }
            Err(error) => {
                let error = workspace_state_load_error(project_root, error);
                let recoverable = error.kind == gwt_core::WorkspaceStateLoadErrorKind::Malformed;
                tracing::warn!(%error, "work events ingest: projection read failed");
                summary.load_error = Some(error);
                if !recoverable {
                    return summary;
                }
                summary.note_rebuild_trigger(WorkEventsRebuildCause::ProjectionUnreadable, None);
                true
            }
        };
    let projection_is_current = store.projection_is_current(SOURCE_CONTEXT_FINGERPRINT_VERSION);
    if !projection_is_current {
        summary.note_rebuild_trigger(WorkEventsRebuildCause::ProjectionVersion, None);
    }
    let mut rebuild_required =
        repair.is_some() || projection_requires_rebuild || !projection_is_current;
    // A healthy, up-to-date projection may replace groups incrementally using
    // previously validated local inputs. Missing/corrupt projections, version
    // rebuilds and explicit proof repair always demand the full live sources.
    let may_reuse_local_payloads = !rebuild_required;
    let local_payload_file = state_path.with_extension("").join("local-payloads-v1");
    let local_payloads = std::cell::OnceCell::<Option<LocalPayloads>>::new();
    let corpus = || {
        may_reuse_local_payloads
            .then(|| {
                local_payloads
                    .get_or_init(|| LocalPayloads::load(&local_payload_file))
                    .as_ref()
            })
            .flatten()
    };
    let mut pending_sources = Vec::new();
    let mut source_key_parts = HashSet::new();
    let mut source_discovery_failed = false;
    let mut deferred_local_groups = false;
    // Issue #4397: the state is kept per source group (one per worktree, one
    // per origin ref). A group whose snapshot matches the stored one is
    // skipped whole; only the others are derived source by source.
    let mut scanned_groups = BTreeMap::<String, ScannedGroup>::new();
    // Every discovered group: its snapshot, and whether it holds a source.
    let mut discovered_groups = BTreeMap::<String, (String, bool)>::new();
    let mut vanished_groups = Vec::new();
    let mut offline_groups = Vec::new();

    // 1) Local worktree filesystems (base/main checkout included): committed
    //    or not, the working copy is the freshest view of each branch's log.
    let listed;
    let worktree_entries = match inventory {
        Some(entries) => entries,
        None => {
            listed = match crate::worktree_inventory::enumerate_worktrees(project_root, None) {
                Ok(entries) => entries,
                Err(error) => {
                    tracing::warn!(%error, "work events ingest: worktree enumeration failed");
                    source_discovery_failed = true;
                    Vec::new()
                }
            };
            &listed
        }
    };
    phases.mark("worktree_list");
    let shard_snapshots_dir = state_path.with_extension("").join("shard-scans");
    let mut shared_local_content = LocalSourceContents::default();
    // A matching group stamp can skip discovery. Rebuilds still enumerate
    // every live source after capture and check file identities before replay.
    let stored_group_snapshots = store
        .group_names()
        .filter_map(|name| {
            store
                .group(name)
                .and_then(|stored| stored.snapshot.clone())
                .map(|snapshot| (name.to_owned(), snapshot))
        })
        .collect::<HashMap<_, _>>();
    let verified_lookup = std::cell::Cell::new(
        (!rebuild_required).then_some(VerifiedGroupLookup::Intake(&stored_group_snapshots)),
    );
    let mut surviving = SurvivingCopies::new(
        project_root,
        &shard_snapshots_dir,
        worktree_entries.iter().map(worktree_group_name).collect(),
    );
    // Keep only one worktree's descriptors alive. A fleet checkout can expose
    // the same thousands of shards through hundreds of worktrees.
    for group in worktree_group_scans(
        worktree_entries,
        Some(&shard_snapshots_dir),
        Some(&verified_lookup),
        None,
    ) {
        let group = match group {
            Ok(group) => group,
            Err(error) => {
                tracing::warn!(%error, "work events ingest: worktree event source discovery failed");
                source_discovery_failed = true;
                continue;
            }
        };
        discovered_groups.insert(group.name.clone(), (group.snapshot.clone(), true));
        if group.verified_snapshot {
            if rebuild_required {
                deferred_local_groups = true;
            } else {
                summary.sources_skipped += group.source_count;
            }
            continue;
        }
        let verified = store
            .group(&group.name)
            .and_then(|stored| stored.snapshot.as_deref())
            == Some(group.snapshot.as_str());
        if verified && !rebuild_required {
            summary.sources_skipped += group.sources.len();
            continue;
        }
        // Revalidate previous payloads against live file identities after the
        // authoritative snapshot. They are never discovery reads.
        if rebuild_required && corpus().is_some_and(|corpus| corpus.has_group(&group)) {
            deferred_local_groups = true;
            continue;
        }
        // The final scan records the folded local sources and snapshot on a
        // rebuild. Discovery still reads the original bytes, but needs a
        // comparison map only while an incremental update remains possible.
        let mut discovered = BTreeMap::new();
        summary.sources_rederived += group.sources.len();
        let mut new_local_keys = HashSet::new();
        if !rebuild_required {
            discovered = group
                .sources
                .iter()
                .map(|(source, key)| {
                    (
                        key.clone(),
                        source_fingerprint_in_context(&source.metadata, &group.context),
                    )
                })
                .collect();
            let additions =
                group_additions(&mut store, &group.name, &discovered, Some(&mut retired))
                    .map(|keys| keys.into_iter().map(str::to_owned).collect())
                    .or_else(|| surviving.settle_changed_worktree(&mut store, &group, &discovered));
            match additions {
                Some(keys) => {
                    summary.sources_skipped += discovered.len() - keys.len();
                    new_local_keys = keys;
                }
                None => {
                    rebuild_required = true;
                    summary.note_rebuild_trigger(
                        WorkEventsRebuildCause::WorktreeSourceChanged,
                        Some(&group.name),
                    );
                    verified_lookup.set(corpus().map(VerifiedGroupLookup::Payloads));
                }
            }
        }
        let prove_identity = rebuild_required && repair.is_none() && summary.load_error.is_none();
        // Without native change identity, read these sources once after capture.
        if prove_identity && !cfg!(unix) {
            deferred_local_groups = true;
            continue;
        }
        for (source, key) in &group.sources {
            if !rebuild_required && !new_local_keys.contains(key) {
                continue;
            }
            before_source_read(&source.events_path);
            let (content, identity) = match read_local_work_event_source(
                &source.events_path,
                source.kind,
                &mut shared_local_content,
                prove_identity.then_some(local_payloads::IdentityObservation::BeforeRead),
            ) {
                Ok(read) => read,
                Err(error) => {
                    tracing::warn!(%error, path=%source.events_path.display(), "work events ingest: worktree shard read failed");
                    source_discovery_failed = true;
                    continue;
                }
            };
            let (reload, fingerprint) = if let Some(identity) = identity {
                (ReloadProof::FileIdentity, identity)
            } else {
                (
                    ReloadProof::SourceMetadata,
                    discovered.get(key).map_or_else(
                        || compact_source_fingerprint_in_context(&source.metadata, &group.context),
                        |fingerprint| compact_source_fingerprint(fingerprint),
                    ),
                )
            };
            pending_sources.push(PendingWorkEventsSource {
                key: SourceKey::capture(key, &mut source_key_parts),
                fingerprint,
                content,
                container: source.container.clone(),
                reload,
            });
        }
        if !rebuild_required {
            scanned_groups.insert(
                group.name,
                ScannedGroup {
                    snapshot: group.snapshot,
                    discovered: SourceSetFingerprint::capture(&discovered),
                },
            );
        }
    }
    let vanished_local = store
        .group_names()
        .filter(|name| name.starts_with(SOURCE_WORKTREE) && !discovered_groups.contains_key(*name))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for name in vanished_local {
        // A worktree on a detached volume took nothing with it. What it had
        // folded stays, unless this pass rebuilds for another reason.
        if name.strip_prefix(SOURCE_WORKTREE).is_some_and(|path| {
            gwt_core::repo_hash::linked_worktree_is_offline(project_root, Path::new(path))
        }) {
            offline_groups.push(name);
            continue;
        }
        // Issue #5767: a worktree gwt removed itself leaves the ledger on the
        // removal's own record; the projection keeps what it had folded.
        let removed_by_gwt = retired.resolve_removed_worktree(&name);
        if !removed_by_gwt
            && store.group(&name).is_some_and(|group| group.sources > 0)
            && !(!rebuild_required
                && !source_discovery_failed
                && surviving.cover_removed_worktree(&store, &name))
        {
            rebuild_required = true;
            summary.note_rebuild_trigger(WorkEventsRebuildCause::WorktreeVanished, Some(&name));
        }
        if !source_discovery_failed {
            let _ = std::fs::remove_file(shard_snapshot_path(&shard_snapshots_dir, &name));
        }
        vanished_groups.push(name);
    }
    drop(shared_local_content);
    phases.mark("worktree_scan");
    phases.mark("worktree_read");

    // 2) Fetched origin/* refs — checkout-free blob reads. Close-kind
    //    filtering inside the intake keeps foreign close state out (FR-384)
    //    and lenient parsing guards against contaminated logs (#3023). A ref
    //    whose commit is unchanged is not read at all.
    let origin_refs = gwt_git::refs::list_origin_refs_with_commit(project_root);
    match &origin_refs {
        Ok(refs) => {
            let ref_scans = refs
                .iter()
                .map(|(refname, commit)| RefScan::new(refname, commit))
                .collect::<Vec<_>>();
            for scan in &ref_scans {
                let holds_sources = store
                    .group(&scan.group)
                    .is_some_and(|group| group.sources > 0);
                discovered_groups
                    .insert(scan.group.clone(), (scan.snapshot.clone(), holds_sources));
            }
            let vanished_refs = store
                .group_names()
                .filter(|name| {
                    name.starts_with(SOURCE_REF) && !discovered_groups.contains_key(*name)
                })
                .map(str::to_owned)
                .collect::<Vec<_>>();
            for name in vanished_refs {
                if store.group(&name).is_some_and(|group| group.sources > 0) {
                    let state = if rebuild_required {
                        VanishedRef::Gone
                    } else {
                        vanished_ref_state(project_root, &mut store, &name, &ref_scans)
                    };
                    match state {
                        VanishedRef::Redundant => {}
                        // Issue #8121: a landed branch vanishes while its
                        // newest sources survive in the ref that merged it.
                        // Its group stays in the ledger, still folded, until
                        // two folded refs hold every source or a rebuild
                        // required for another reason drops it.
                        VanishedRef::Awaited => continue,
                        VanishedRef::Gone => {
                            rebuild_required = true;
                            summary.note_rebuild_trigger(
                                WorkEventsRebuildCause::RefVanished,
                                Some(&name),
                            );
                        }
                    }
                }
                vanished_groups.push(name);
            }

            let mut batch = ref_scans
                .iter()
                .filter(|scan| {
                    rebuild_required
                        || store
                            .group(&scan.group)
                            .and_then(|group| group.snapshot.as_deref())
                            != Some(scan.snapshot.as_str())
                })
                .collect::<Vec<_>>();
            let mut result = (!batch.is_empty())
                .then(|| read_ref_batch(project_root, &batch, &mut store, rebuild_required));
            if let Some(Ok(read)) = &result {
                if read.requires_rebuild {
                    rebuild_required = true;
                    summary.note_rebuild_trigger(
                        WorkEventsRebuildCause::RefSourceChanged,
                        read.rebuild_group.as_deref(),
                    );
                    if batch.len() < ref_scans.len() {
                        // The unchanged refs' payloads are needed as well.
                        drop(result.take());
                        batch = ref_scans.iter().collect();
                        result = Some(read_ref_batch(project_root, &batch, &mut store, true));
                    }
                }
            }
            let batched = batch
                .iter()
                .map(|scan| scan.group.as_str())
                .collect::<HashSet<_>>();
            for scan in &ref_scans {
                if !batched.contains(scan.group.as_str()) {
                    summary.sources_skipped +=
                        store.group(&scan.group).map_or(0, |group| group.sources);
                }
            }

            match result {
                None => {}
                Some(Ok(RefBatch {
                    blobs_by_ref,
                    discovered: discovered_by_ref,
                    new_keys,
                    ..
                })) => {
                    let mut shared_content_by_oid_path =
                        HashMap::<(String, String), Result<Arc<str>, String>>::new();
                    for ((scan, blobs), discovered) in
                        batch.iter().zip(blobs_by_ref).zip(discovered_by_ref)
                    {
                        summary.sources_rederived += discovered.count;
                        discovered_groups.insert(
                            scan.group.clone(),
                            (scan.snapshot.clone(), discovered.count > 0),
                        );
                        for blob in blobs {
                            if is_ignorable_work_event_store_entry(Path::new(&blob.path)) {
                                continue;
                            }
                            let kind = match work_event_source_kind_for_ref_path(&blob.path) {
                                Ok(kind) => kind,
                                Err(error) => {
                                    tracing::warn!(%error, path = %blob.path, "work events ingest: invalid ref event source path");
                                    source_discovery_failed = true;
                                    continue;
                                }
                            };
                            let key = format!("{SOURCE_REF}{}:{}", scan.refname, blob.path);
                            if blob.content.is_none()
                                || (!rebuild_required && !new_keys.contains(&key))
                            {
                                summary.sources_skipped += 1;
                                continue;
                            }
                            match pending_ref_source(
                                scan,
                                &blob,
                                kind,
                                &key,
                                &mut shared_content_by_oid_path,
                                &mut source_key_parts,
                            ) {
                                Ok(source) => pending_sources.push(source),
                                Err(error) => {
                                    tracing::warn!(%error, source = %key, "work events ingest: ref source validation failed");
                                    source_discovery_failed = true;
                                }
                            }
                        }
                        scanned_groups.insert(
                            scan.group.clone(),
                            ScannedGroup {
                                snapshot: scan.snapshot.clone(),
                                discovered,
                            },
                        );
                    }
                }
                Some(Err(error)) => {
                    tracing::warn!(%error, "work events ingest: ref event batch discovery failed");
                    source_discovery_failed = true;
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "work events ingest: origin ref listing failed");
            source_discovery_failed = true;
        }
    }
    phases.mark("ref_scan");
    if rebuild_required {
        // The new projection is derived without these sources, so the ledger
        // must not call them folded when the volume returns.
        vanished_groups.append(&mut offline_groups);
    }

    let close_path = work_items_path
        .parent()
        .map(|parent| parent.join("work-events-closed.jsonl"));
    // Explicit repair and a full rebuild verify the log itself; every other
    // pass may reuse the fingerprint recorded for its unchanged length and
    // modification time instead of reading it (Issue #8121).
    let verify_close_log = repair.is_some() || rebuild_required;
    let close_fingerprint = close_path.as_ref().map(|path| {
        if verify_close_log {
            gwt_core::workspace_projection::verified_close_log_fingerprint(path)
        } else {
            gwt_core::workspace_projection::close_log_fingerprint(path)
        }
    });
    let mut pending_local_lifecycle = match close_fingerprint {
        Some(Ok(Some(fingerprint))) => {
            let key = format!(
                "{SOURCE_LOCAL_LIFECYCLE}{}",
                close_path.as_ref().unwrap().display()
            );
            Some((key, fingerprint))
        }
        Some(Ok(None)) | None => None,
        Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
        Some(Err(error)) => {
            tracing::warn!(%error, "work events ingest: local lifecycle log read failed");
            return summary;
        }
    };

    let discovered_source_list_fingerprint = group_list_fingerprint(&discovered_groups);
    let had_source_list_fingerprint = store.contains(SOURCE_LIST);
    let source_list_changed = !store.is_current(SOURCE_LIST, &discovered_source_list_fingerprint);

    if !rebuild_required
        && pending_local_lifecycle
            .as_ref()
            .is_some_and(|(key, fingerprint)| store.is_current(key, fingerprint))
    {
        summary.sources_skipped += 1;
        pending_local_lifecycle = None;
    }

    if rebuild_required && source_discovery_failed {
        tracing::warn!(
            "work events ingest: projection rebuild deferred because source discovery was incomplete"
        );
        return summary;
    }

    if summary.load_error.is_some() || repair.is_some() {
        // Healthy projections can reflect intentional source deletion. A
        // damaged projection or close proof cannot prove what a missing or
        // truncated source held, so retain its bytes unless every previously
        // recorded shared source is still available unchanged. Explicit repair
        // alone may extend the home log after its exact recorded record prefix.
        // Newly discovered sources may be added.
        let available = pending_sources
            .iter()
            .map(|source| (source.key.parts(), &source.fingerprint))
            .collect::<HashMap<_, _>>();
        let known_groups = store
            .group_names()
            .filter(|name| name.starts_with(SOURCE_WORKTREE) || name.starts_with(SOURCE_REF))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut relocated = HashSet::new();
        let held_shards = available
            .keys()
            .filter_map(|(_, suffix)| event_shard_name(suffix))
            .collect::<HashSet<_>>();
        let shared_incomplete = known_groups.iter().any(|group| {
            store.group_sources(group).is_none_or(|sources| {
                let incomplete = sources.iter().any(|(key, fingerprint)| {
                    !SourceKey::split(key)
                        .and_then(|key| available.get(&key))
                        .is_some_and(|current| source_fingerprint_matches(current, fingerprint))
                });
                incomplete
                    && !relocated_event_group(
                        group,
                        sources,
                        worktree_entries,
                        &available,
                        &known_groups,
                    )
                    .is_some_and(|target| relocated.insert(target))
                    && !vanished_group_is_held_elsewhere(group, sources, &available, &held_shards)
            })
        });
        let local_incomplete = close_path.as_ref().is_some_and(|path| {
            let key = format!("{SOURCE_LOCAL_LIFECYCLE}{}", path.display());
            store.contains(&key)
                && !pending_local_lifecycle
                    .as_ref()
                    .is_some_and(|(_, fingerprint)| {
                        store.is_current(&key, fingerprint)
                            || (repair.is_some()
                                && recorded_close_prefix_matches(&store, &key, path))
                    })
        });
        if shared_incomplete || local_incomplete {
            let message =
                "recovery refused: a previously recorded event source is missing or changed";
            if let Some(error) = summary.load_error.as_mut() {
                error.message.push_str(&format!("; {message}"));
            }
            if let Some(repair) = repair {
                repair.failure.replace(Some(message.into()));
            }
            return summary;
        }
    }

    if !deferred_local_groups && pending_sources.is_empty() && pending_local_lifecycle.is_none() {
        let authoritative_empty_source_deletion =
            rebuild_required && source_list_changed && had_source_list_fingerprint;
        if rebuild_required && !authoritative_empty_source_deletion {
            tracing::warn!(
                "work events ingest: projection rebuild deferred because no shared or local lifecycle source was readable"
            );
            return summary;
        }
        if !authoritative_empty_source_deletion {
            // Nothing to ingest, but the snapshots this pass verified (and a
            // migrated legacy state) still spare the next pass the work.
            record_scanned_groups(&mut store, &scanned_groups, &[]);
            for name in &vanished_groups {
                store.remove_group(name);
            }
            if !source_discovery_failed {
                store.record(SOURCE_LIST, discovered_source_list_fingerprint);
            }
            if save_intake_store(&mut store, &mut summary) {
                retired.forget_resolved();
            }
            phases.mark("state_save");
            return summary;
        }
    }

    let mut new_corpus = (rebuild_required && repair.is_none() && summary.load_error.is_none())
        .then(LocalPayloadBuilder::default);
    let mut local_fold = LocalRebuildFold {
        stored_snapshots: &stored_group_snapshots,
        snapshots: BTreeMap::new(),
        replayed: BTreeMap::new(),
    };
    before_intake();
    let intake = if rebuild_required {
        let recovery_required = summary.load_error.is_some() || repair.is_some();
        let recovery_error = |message: &str| {
            if let Some(error) = summary.load_error.as_ref() {
                let mut error = error.clone();
                error.message.push_str(&format!("; {message}"));
                gwt_core::GwtError::WorkspaceStateLoad(error)
            } else {
                gwt_core::GwtError::Other(message.into())
            }
        };
        let load_shared_contents = || {
            if !recovery_required {
                let original = origin_refs
                    .as_deref()
                    .expect("incomplete discovery already returned");
                reload_changed_rebuild_refs(
                    project_root,
                    original,
                    &mut scanned_groups,
                    &mut pending_sources,
                    &mut source_key_parts,
                )?;
            }
            // Projection/proof recovery needs both generations for comparison.
            let expected_sources = recovery_required.then(|| {
                pending_sources
                    .iter()
                    .map(|source| (source.key.clone(), source.fingerprint))
                    .collect::<SourceFingerprints>()
            });
            let loaded = load_pending_sources_for_rebuild(
                std::mem::take(&mut pending_sources),
                worktree_entries,
                Some(&shard_snapshots_dir),
                &mut source_key_parts,
                corpus(),
                new_corpus.as_mut(),
                &mut local_fold,
            )?;
            if let Some(expected_sources) = expected_sources.as_ref() {
                // Discovery preceded the authoritative snapshot. Refuse
                // recovery if that source set became incomplete before prepare.
                let available = loaded
                    .1
                    .iter()
                    .map(|(key, value)| (key.parts(), value))
                    .collect::<HashMap<_, _>>();
                if expected_sources.iter().any(|(key, fingerprint)| {
                    available.get(&key.parts()).copied() != Some(fingerprint)
                }) {
                    return Err(recovery_error(
                        "recovery refused: an event source disappeared or changed before intake",
                    ));
                }
                // Validate the discovered lifecycle history. The core also
                // compares its locked snapshot before publishing, so a later
                // writer cannot be overwritten or marked ingested.
                if let (Some(path), Some((_, expected))) =
                    (close_path.as_ref(), pending_local_lifecycle.as_ref())
                {
                    let actual =
                        gwt_core::workspace_projection::verified_close_log_fingerprint(path)
                            .map_err(|cause| gwt_core::WorkspaceStateLoadError::io(path, cause))?;
                    if actual.as_ref() != Some(expected) {
                        return Err(recovery_error(
                            "recovery refused: local lifecycle history changed before intake",
                        ));
                    }
                }
            }
            #[cfg(test)]
            AFTER_REBUILD_SOURCES_LOADED.with(|slot| {
                if let Some(writer) = slot.take() {
                    writer();
                }
            });
            Ok(loaded)
        };
        if let Some(repair) = repair {
            gwt_core::work_events_intake::repair_work_events_with_shared_loader(
                work_items_path,
                repair.work_id,
                load_shared_contents,
                close_path.as_deref(),
                repair.validate_candidate,
                repair.before_publication,
            )
        } else if corpus().is_some() {
            gwt_core::work_events_intake::replace_healthy_work_events_with_publication_retries(
                work_items_path,
                load_shared_contents,
                close_path.as_deref(),
                rebuild_publication_retries(),
            )
        } else {
            rebuild_work_events_with_publication_retries(
                work_items_path,
                load_shared_contents,
                close_path.as_deref(),
                recovery_required,
                rebuild_publication_retries(),
            )
        }
    } else {
        // A close writer can append successfully and fail to save Works while
        // this pass prepares shared events. Include lifecycle truth and its CAS
        // guard even when discovery considered its fingerprint current.
        let shared_sources = pending_sources
            .iter()
            .map(|source| {
                SharedWorkEventsSource::with_shared_container(
                    Arc::clone(&source.content),
                    source.container.clone(),
                )
            })
            .collect::<Vec<_>>();
        ingest_work_event_sources_with_local_path(
            work_items_path,
            shared_sources,
            close_path.as_deref(),
        )
        .map(|(report, local_fingerprint)| {
            (
                report,
                pending_sources
                    .iter()
                    .map(|source| (source.key.clone(), source.fingerprint))
                    .collect(),
                local_fingerprint,
            )
        })
    };
    drop(pending_sources);
    drop(source_key_parts);
    phases.mark("intake");
    match intake {
        Ok((report, shared_fingerprints, local_fingerprint)) => {
            summary.load_error = None;
            summary.sources_ingested = shared_fingerprints.len()
                + local_fold.replayed.values().sum::<usize>()
                + usize::from(local_fingerprint.is_some());
            summary.events_applied = report.applied;
            summary.projection_rebuilt = rebuild_required;
            summary.republished_after_conflict = report.publication_retries > 0;
            if rebuild_required {
                // A semantics rebuild establishes a new source snapshot. A
                // fingerprint retained for a source that was not actually
                // folded would make a later-restored source look current and
                // permanently skip its events.
                record_rebuilt_groups(
                    &mut store,
                    &discovered_groups,
                    &scanned_groups,
                    local_fold.snapshots,
                    &local_fold.replayed,
                    shared_fingerprints,
                );
                store.record_projection_version(SOURCE_CONTEXT_FINGERPRINT_VERSION);
            } else {
                record_scanned_groups(&mut store, &scanned_groups, &shared_fingerprints);
                for name in &vanished_groups {
                    store.remove_group(name);
                }
            }
            if let (Some(path), Some(fingerprint)) = (close_path.as_ref(), local_fingerprint) {
                store.record(
                    format!("{SOURCE_LOCAL_LIFECYCLE}{}", path.display()),
                    fingerprint,
                );
            }
            store.record(SOURCE_LIST, discovered_source_list_fingerprint);
            if save_intake_store(&mut store, &mut summary) {
                retired.forget_resolved();
            }
            if summary.state_bytes_written > 0 {
                if let Some(new_corpus) = new_corpus {
                    new_corpus.save(&local_payload_file);
                }
            }
            phases.mark("state_save");
        }
        Err(error) => {
            // A publication conflict follows complete input validation. Keep
            // only those disposable bytes for a later identity-checked pass.
            // The winning Works and the intake index remain authoritative.
            if may_reuse_local_payloads
                && matches!(error, gwt_core::GwtError::WorkEventsIntakeSnapshotChanged)
            {
                if let Some(new_corpus) = new_corpus {
                    new_corpus.save(&local_payload_file);
                }
            }
            tracing::warn!(%error, "work events ingest: globally ordered intake failed");
            if let Some(repair) = repair {
                repair.failure.replace(Some(error.to_string()));
            }
            if matches!(error, gwt_core::GwtError::WorkspaceStateLoad(_)) {
                summary.load_error = Some(workspace_state_load_error(project_root, error));
            }
        }
    }
    summary
}

/// One group this pass derived source by source.
struct ScannedGroup {
    snapshot: String,
    discovered: SourceSetFingerprint,
}

/// The final snapshot check needs identity, not another owned copy of every
/// source path. BTreeMap order and length prefixes make this content signature
/// deterministic and unambiguous while keeping each scanned group fixed-size.
#[derive(Debug, PartialEq, Eq)]
struct SourceSetFingerprint {
    count: usize,
    digest: [u8; 32],
}

impl SourceSetFingerprint {
    fn capture(sources: &BTreeMap<String, String>) -> Self {
        Self::capture_ordered(sources)
    }

    // Git descriptors are also unique and sorted by path within each ref.
    fn capture_ordered<K: AsRef<str>, V: AsRef<str>>(
        sources: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        let mut hasher = Sha256::new();
        let mut count = 0;
        for (key, fingerprint) in sources {
            count += 1;
            for field in [key.as_ref(), fingerprint.as_ref()] {
                hasher.update((field.len() as u64).to_le_bytes());
                hasher.update(field.as_bytes());
            }
        }
        Self {
            count,
            digest: hasher.finalize().into(),
        }
    }

    fn matches(&self, sources: &BTreeMap<String, String>) -> bool {
        self.count == sources.len() && *self == Self::capture(sources)
    }
}

/// The fingerprints `discovered` adds to `group`, or `None` when a source
/// the store holds changed or disappeared, or the group's history is
/// unreadable. Either way a rebuild is required.
///
/// Issue #8121: a source an execution recovery retired is the one
/// disappearance that is not a rebuild. Its fingerprint is dropped here, by
/// the ingest, on the recovery's own record (`retired`), never on what the
/// archive directory happens to hold.
fn group_additions<'a>(
    store: &mut WorkEventsIntakeStore,
    group: &str,
    discovered: &'a BTreeMap<String, String>,
    retired: Option<&mut RetiredSources>,
) -> Option<Vec<&'a str>> {
    let Some(previous) = store.group_sources(group) else {
        tracing::info!(group, "work events ingest: known sources unreadable");
        store.evict_clean_group_sources(group);
        return None;
    };
    let (changed, missing) = known_source_differences(previous, discovered);
    let mut retired_keys = Vec::new();
    if changed == 0 && missing > 0 {
        let missing_keys = previous
            .keys()
            .filter(|key| !discovered.contains_key(*key))
            .cloned()
            .collect::<Vec<_>>();
        if retired
            .as_deref()
            .is_some_and(|retired| retired.covers(group, &missing_keys))
        {
            retired_keys = missing_keys;
        }
    }
    if changed + missing > retired_keys.len() {
        // Issue #8121: which kind of difference turns a pass into a full
        // rebuild. Every known source differing points at the group's
        // container context; a few point at the files themselves.
        tracing::info!(
            group,
            known = previous.len(),
            discovered = discovered.len(),
            changed,
            missing,
            "work events ingest: known sources differ"
        );
        store.evict_clean_group_sources(group);
        return None;
    }
    let additions = discovered
        .keys()
        .filter(|key| !previous.contains_key(*key))
        .map(String::as_str)
        .collect();
    if let Some(retired) = retired {
        retired.resolve_absent(group, discovered);
    }
    if !retired_keys.is_empty() {
        let dropped = store.remove_group_sources(group, &retired_keys);
        tracing::info!(
            group,
            dropped,
            "work events ingest: retired sources dropped without a rebuild"
        );
    }
    store.evict_clean_group_sources(group);
    Some(additions)
}

/// The recovery's list of sources it moved out of a worktree store, and the
/// rows this pass has settled (Issue #8121).
struct RetiredSources {
    state_path: PathBuf,
    rows: HashSet<gwt_core::work_events_intake::RetiredWorktreeSource>,
    resolved: HashSet<gwt_core::work_events_intake::RetiredWorktreeSource>,
}

impl RetiredSources {
    fn load(state_path: &Path) -> Self {
        Self {
            state_path: state_path.to_path_buf(),
            rows: gwt_core::work_events_intake::read_retired_worktree_sources(state_path),
            resolved: HashSet::new(),
        }
    }

    /// The row a source key of `group` would have been retired under.
    fn row(
        worktree: &Path,
        group: &str,
        key: &str,
    ) -> Option<gwt_core::work_events_intake::RetiredWorktreeSource> {
        let relative = key.strip_prefix(group)?.trim_start_matches(['/', '\\']);
        Some(gwt_core::work_events_intake::RetiredWorktreeSource::new(
            worktree, relative,
        ))
    }

    fn worktree(&self, group: &str) -> Option<PathBuf> {
        if self.rows.is_empty() {
            return None;
        }
        dunce::canonicalize(group.strip_prefix(SOURCE_WORKTREE)?).ok()
    }

    /// Whether the recovery recorded every one of `keys`.
    fn covers(&self, group: &str, keys: &[String]) -> bool {
        let Some(worktree) = self.worktree(group) else {
            return false;
        };
        keys.iter()
            .all(|key| Self::row(&worktree, group, key).is_some_and(|row| self.rows.contains(&row)))
    }

    /// Settle the rows of `group` whose file is gone: held ones are being
    /// dropped by this pass, the others were never folded from this store.
    /// A row whose file is still there (the recovery stopped before removing
    /// it) stays listed.
    fn resolve_absent(&mut self, group: &str, discovered: &BTreeMap<String, String>) {
        let Some(worktree) = self.worktree(group) else {
            return;
        };
        let worktree = worktree.display().to_string();
        // read_dir may append native Windows separators to a store prefix
        // containing '/'. Compare path components, not separator spellings.
        let present = discovered
            .keys()
            .filter_map(|key| {
                key.strip_prefix(group)
                    .map(|suffix| Path::new(suffix.trim_start_matches(['/', '\\'])))
            })
            .collect::<HashSet<_>>();
        for row in &self.rows {
            if row.worktree != worktree || row.path.is_empty() {
                continue;
            }
            if !present.contains(Path::new(&row.path)) {
                self.resolved.insert(row.clone());
            }
        }
    }

    /// Whether a worktree removal recorded the vanished `group`, settling its
    /// row (Issue #5767). A directory that still exists was not removed yet,
    /// or was created again: its row says nothing about this pass.
    fn resolve_removed_worktree(&mut self, group: &str) -> bool {
        let Some(worktree) = group.strip_prefix(SOURCE_WORKTREE).map(Path::new) else {
            return false;
        };
        let row = gwt_core::work_events_intake::RetiredWorktreeSource::whole_worktree(worktree);
        if !self.rows.contains(&row) || worktree.exists() {
            return false;
        }
        self.resolved.insert(row);
        true
    }

    fn forget_resolved(&self) {
        if let Err(error) = gwt_core::work_events_intake::forget_retired_worktree_sources(
            &self.state_path,
            &self.resolved,
        ) {
            tracing::warn!(%error, "work events ingest: retired source list was not pruned");
        }
    }
}

/// How many known sources were rediscovered with another fingerprint, and how
/// many were not rediscovered at all.
fn known_source_differences(
    previous: &BTreeMap<String, String>,
    discovered: &BTreeMap<String, String>,
) -> (usize, usize) {
    previous.iter().fold(
        (0, 0),
        |(changed, missing), (key, fingerprint)| match discovered.get(key) {
            Some(found) if found == fingerprint => (changed, missing),
            Some(_) => (changed + 1, missing),
            None => (changed, missing + 1),
        },
    )
}

/// After an incremental pass: add what was ingested to each derived group.
/// A snapshot is recorded only when the group now holds exactly what that
/// scan discovered, so a source that failed to read is retried next pass.
fn record_scanned_groups(
    store: &mut WorkEventsIntakeStore,
    scanned_groups: &BTreeMap<String, ScannedGroup>,
    ingested: &[(SourceKey, [u8; 32])],
) {
    let mut ingested_by_group = HashMap::<&str, Vec<&(SourceKey, [u8; 32])>>::new();
    for source in ingested {
        ingested_by_group
            .entry(&source.0.group)
            .or_default()
            .push(source);
    }
    for (group, scanned) in scanned_groups {
        let Some(previous) = store.group_sources(group) else {
            continue;
        };
        let additions = ingested_by_group.remove(group.as_str()).unwrap_or_default();
        // A metadata-only verification borrows the held group. An actual
        // addition needs one owned replacement, never two full-map clones.
        let mut updated = (!additions.is_empty()).then(|| previous.clone());
        if let Some(sources) = updated.as_mut() {
            for (key, fingerprint) in additions {
                sources.insert(key.restore(), restore_source_fingerprint(fingerprint));
            }
        }
        let sources = updated.as_ref().unwrap_or(previous);
        let empty = sources.is_empty();
        let changed = sources != previous;
        let snapshot = scanned
            .discovered
            .matches(sources)
            .then(|| scanned.snapshot.clone());
        if store.group(group).is_none() && empty && snapshot.is_none() {
            // Nothing held and nothing verified: there is no information to
            // record, and a pass that failed to read must not mutate state.
            store.evict_clean_group_sources(group);
            continue;
        }
        if store.group(group).is_none() || changed {
            store.set_group(group, snapshot, updated.unwrap_or_default());
        } else {
            store.set_group_snapshot(group, snapshot);
        }
        store.evict_clean_group_sources(group);
    }
}

/// After a rebuild: the folded sources become the whole state.
fn record_rebuilt_groups(
    store: &mut WorkEventsIntakeStore,
    discovered_groups: &BTreeMap<String, (String, bool)>,
    scanned_groups: &BTreeMap<String, ScannedGroup>,
    mut folded_local_snapshots: BTreeMap<String, String>,
    replayed: &BTreeMap<String, usize>,
    ingested: SourceFingerprints,
) {
    // A replayed group folded exactly the sources its stored fingerprints and
    // snapshot record, so neither is loaded or written again.
    store.clear_except(|group| replayed.contains_key(group));
    let mut groups = BTreeMap::<String, BTreeMap<String, String>>::new();
    for (key, fingerprint) in ingested {
        groups
            .entry(key.group.to_string())
            .or_default()
            .insert(key.restore(), restore_source_fingerprint(&fingerprint));
    }
    for name in discovered_groups.keys() {
        if !replayed.contains_key(name) {
            groups.entry(name.clone()).or_default();
        }
    }
    for (name, sources) in groups {
        let snapshot = if name.starts_with(SOURCE_WORKTREE) {
            folded_local_snapshots.remove(&name)
        } else {
            scanned_groups
                .get(&name)
                .filter(|scanned| scanned.discovered.matches(&sources))
                .map(|scanned| scanned.snapshot.clone())
        };
        store.set_group(&name, snapshot, sources);
    }
}

fn save_intake_store(
    store: &mut WorkEventsIntakeStore,
    summary: &mut WorkEventsIngestSummary,
) -> bool {
    let saved = match store.save() {
        Ok(report) => {
            summary.state_bytes_written = report.bytes_written;
            true
        }
        Err(error) => {
            tracing::warn!(%error, "work events ingest: state save failed");
            false
        }
    };
    summary.state_sources = store.source_count();
    summary.state_bytes = store.stored_bytes();
    saved
}

/// One fetched origin ref and the snapshot of its event trees.
struct RefScan {
    refname: String,
    commit: String,
    group: String,
    container: Option<Arc<WorkspaceExecutionContainerRef>>,
    context: String,
    snapshot: String,
}

impl RefScan {
    fn new(refname: &str, commit: &str) -> Self {
        let container = origin_ref_execution_container(refname).map(Arc::new);
        let context = container_context(container.as_deref());
        // A commit pins its whole tree, so an unchanged commit is an
        // unchanged set of event sources.
        let snapshot = group_snapshot("ref-commit-v1", &context, [("commit", commit)]);
        Self {
            refname: refname.to_string(),
            commit: commit.to_string(),
            group: format!("{SOURCE_REF}{refname}"),
            container,
            context,
            snapshot,
        }
    }
}

struct RefBatch {
    blobs_by_ref: Vec<Vec<gwt_git::blob::WorkEventBlob>>,
    /// Per batched ref: identity of its sources, without retaining their paths.
    discovered: Vec<SourceSetFingerprint>,
    /// Sources the store did not hold yet.
    new_keys: HashSet<String>,
    requires_rebuild: bool,
    /// The first ref group whose held source changed or disappeared.
    rebuild_group: Option<String>,
}

/// Read the event trees of `batch` in one `cat-file --batch` pass and select
/// payloads: all of them when `select_all`, otherwise only the sources the
/// store does not hold yet. A held source that changed or disappeared marks
/// the batch as requiring a rebuild and selects everything.
fn read_ref_batch(
    project_root: &Path,
    batch: &[&RefScan],
    store: &mut WorkEventsIntakeStore,
    select_all: bool,
) -> gwt_core::Result<RefBatch> {
    let commits = batch
        .iter()
        .map(|scan| scan.commit.clone())
        .collect::<Vec<_>>();
    let mut discovered = Vec::with_capacity(batch.len());
    let mut new_keys = HashSet::new();
    let mut requires_rebuild = false;
    let mut rebuild_group = None;
    let blobs_by_ref = gwt_git::blob::work_event_blobs_batch(
        project_root,
        &commits,
        EVENTS_TREE_PATH,
        EVENTS_TREE_DIR,
        |descriptors_by_ref| {
            let mut all_oids = HashSet::new();
            let mut new_oids = HashSet::new();
            for (scan, descriptors) in batch.iter().zip(descriptors_by_ref) {
                let entries = descriptors
                    .iter()
                    .filter(|descriptor| {
                        !is_ignorable_work_event_store_entry(Path::new(&descriptor.path))
                    })
                    .map(|descriptor| {
                        all_oids.insert(descriptor.oid.as_str());
                        (
                            format!("{SOURCE_REF}{}:{}", scan.refname, descriptor.path),
                            source_fingerprint_in_context(&descriptor.oid, &scan.context),
                            descriptor.oid.as_str(),
                        )
                    });
                if select_all || requires_rebuild {
                    discovered.push(SourceSetFingerprint::capture_ordered(
                        entries.map(|(key, fingerprint, _)| (key, fingerprint)),
                    ));
                    continue;
                }
                let mut sources = BTreeMap::new();
                let mut oid_by_key = HashMap::new();
                for (key, fingerprint, oid) in entries {
                    sources.insert(key.clone(), fingerprint);
                    oid_by_key.insert(key, oid);
                }
                match group_additions(store, &scan.group, &sources, None) {
                    Some(keys) => {
                        for key in keys {
                            new_oids.insert(oid_by_key[key].to_string());
                            new_keys.insert(key.to_string());
                        }
                    }
                    None => {
                        requires_rebuild = true;
                        rebuild_group = Some(scan.group.to_string());
                    }
                }
                discovered.push(SourceSetFingerprint::capture(&sources));
            }
            if select_all || requires_rebuild {
                all_oids.into_iter().map(str::to_owned).collect()
            } else {
                new_oids
            }
        },
    )?;
    Ok(RefBatch {
        blobs_by_ref,
        discovered,
        new_keys,
        requires_rebuild,
        rebuild_group,
    })
}

/// Surviving refs consulted for a vanished ref's sources.
const VANISHED_REF_WITNESSES: usize = 4;

/// Per project and vanished group: the witness set that last answered
/// [`VanishedRef::Awaited`].
type AwaitedVanishedRefs = HashMap<(PathBuf, String), [u8; 32]>;

/// What the surviving refs say about a vanished ref's sources.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VanishedRef {
    /// Every source is still folded from two refs: dropping the group leaves
    /// the fold unchanged.
    Redundant,
    /// Every source survives, but not yet twice among folded refs — a landed
    /// branch whose newest sources are in the ref that merged it. The group
    /// stays in the ledger, still folded, until it becomes redundant.
    Awaited,
    /// Some source survives nowhere: only a rebuild removes it from the fold.
    Gone,
}

/// Whether dropping the vanished ref `group` leaves the fold unchanged. A ref
/// source resolves the same from every ref, and identical copies beyond the
/// second never change the fold, so the group is redundant once every source
/// it held is still held twice. The largest surviving refs are the ones that
/// merged it; anything short of proof keeps the group or the rebuild.
fn vanished_ref_state(
    project_root: &Path,
    store: &mut WorkEventsIntakeStore,
    group: &str,
    survivors: &[RefScan],
) -> VanishedRef {
    let Some(refname) = group.strip_prefix(SOURCE_REF) else {
        return VanishedRef::Gone;
    };
    // Only a ref folded at its current commit is a witness of redundancy: its
    // copies are already part of the projection whatever happens later in
    // this pass. A ref that moved is folded by this pass, so it can show that
    // a source survives, but not yet that the fold already counts it.
    let mut folded = Vec::new();
    let mut moved = Vec::new();
    for scan in survivors {
        let Some(held) = store.group(&scan.group) else {
            continue;
        };
        if held.snapshot.as_deref() == Some(scan.snapshot.as_str()) {
            folded.push((held.sources, scan));
        } else {
            moved.push((held.sources, scan));
        }
    }
    for witnesses in [&mut folded, &mut moved] {
        witnesses.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| left.1.refname.cmp(&right.1.refname))
        });
        witnesses.truncate(VANISHED_REF_WITNESSES);
    }
    // An awaited group is asked again on every pass. The answer depends only
    // on the witnesses, so an unchanged witness set is not listed again.
    static AWAITED: OnceLock<Mutex<AwaitedVanishedRefs>> = OnceLock::new();
    let awaited = || {
        AWAITED
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let asked = {
        let mut hash = Sha256::new();
        for (witnesses, kind) in [(&folded, b'f'), (&moved, b'm')] {
            for (_, scan) in witnesses {
                hash.update([kind]);
                hash.update(scan.refname.as_bytes());
                hash.update([0]);
                hash.update(scan.commit.as_bytes());
                hash.update([0]);
            }
        }
        <[u8; 32]>::from(hash.finalize())
    };
    let awaited_key = (project_root.to_path_buf(), group.to_string());
    if awaited().get(&awaited_key) == Some(&asked) {
        return VanishedRef::Awaited;
    }
    let commits = folded
        .iter()
        .chain(&moved)
        .map(|(_, scan)| scan.commit.clone())
        .collect::<Vec<_>>();
    let context = container_context(origin_ref_execution_container(refname).as_ref());
    let Some(held) = store.group_sources(group) else {
        return VanishedRef::Gone;
    };
    // Per source: copies among folded witnesses, copies among all witnesses.
    let mut copies = HashMap::<&str, (usize, usize)>::with_capacity(held.len());
    let listed = gwt_git::blob::work_event_blobs_batch(
        project_root,
        &commits,
        EVENTS_TREE_PATH,
        EVENTS_TREE_DIR,
        |descriptors_by_ref| {
            for (index, descriptors) in descriptors_by_ref.iter().enumerate() {
                for descriptor in descriptors {
                    let key = format!("{group}:{}", descriptor.path);
                    if let Some((key, fingerprint)) = held.get_key_value(&key) {
                        if *fingerprint == source_fingerprint_in_context(&descriptor.oid, &context)
                        {
                            let seen = copies.entry(key.as_str()).or_default();
                            seen.0 += usize::from(index < folded.len());
                            seen.1 += 1;
                        }
                    }
                }
            }
            HashSet::new()
        },
    );
    let seen = |key: &String| copies.get(key.as_str()).copied().unwrap_or_default();
    let state = if listed.is_err() {
        VanishedRef::Gone
    } else if held.keys().all(|key| seen(key).0 >= 2) {
        VanishedRef::Redundant
    } else if held.keys().all(|key| seen(key).1 >= 1) {
        VanishedRef::Awaited
    } else {
        VanishedRef::Gone
    };
    tracing::info!(
        group,
        sources = held.len(),
        witnesses = folded.len(),
        moved_witnesses = moved.len(),
        redundant = state == VanishedRef::Redundant,
        awaited = state == VanishedRef::Awaited,
        "work events ingest: vanished ref checked against surviving refs"
    );
    store.evict_clean_group_sources(group);
    if state == VanishedRef::Awaited {
        awaited().insert(awaited_key, asked);
    } else {
        awaited().remove(&awaited_key);
    }
    state
}

/// A fetched Git object is immutable, but a ref can move while its payloads
/// or the local worktrees are being prepared. Replace only changed ref groups
/// after capturing Works. A missing ref contributes no sources.
fn reload_changed_rebuild_refs(
    repo: &Path,
    original: &[(String, String)],
    scanned_groups: &mut BTreeMap<String, ScannedGroup>,
    pending: &mut Vec<PendingWorkEventsSource>,
    parts: &mut HashSet<Arc<str>>,
) -> gwt_core::Result<()> {
    let current = gwt_git::refs::list_origin_refs_with_commit(repo)?;
    if current == original {
        return Ok(());
    }
    let previous = original
        .iter()
        .map(|(name, oid)| (name, oid))
        .collect::<HashMap<_, _>>();
    let mut unchanged = HashSet::new();
    let mut changed = Vec::new();
    for (name, oid) in &current {
        if previous.get(name) == Some(&oid) {
            unchanged.insert(name.as_str());
        } else {
            changed.push(RefScan::new(name, oid));
        }
    }
    scanned_groups.retain(|name, _| {
        name.strip_prefix(SOURCE_REF)
            .is_none_or(|name| unchanged.contains(name))
    });
    pending.retain(|source| {
        source
            .key
            .group
            .strip_prefix(SOURCE_REF)
            .is_none_or(|name| unchanged.contains(name))
    });
    let commits = changed
        .iter()
        .map(|scan| scan.commit.clone())
        .collect::<Vec<_>>();
    let by_ref = gwt_git::blob::work_event_blobs_batch(
        repo,
        &commits,
        EVENTS_TREE_PATH,
        EVENTS_TREE_DIR,
        |descriptors| {
            descriptors
                .iter()
                .flatten()
                .filter(|entry| !is_ignorable_work_event_store_entry(Path::new(&entry.path)))
                .map(|entry| entry.oid.clone())
                .collect()
        },
    )?;
    let mut by_oid_path = HashMap::new();
    for (scan, blobs) in changed.iter().zip(by_ref) {
        let mut discovered = BTreeMap::new();
        for blob in blobs {
            if is_ignorable_work_event_store_entry(Path::new(&blob.path)) {
                continue;
            }
            let kind = work_event_source_kind_for_ref_path(&blob.path)?;
            let key = format!("{SOURCE_REF}{}:{}", scan.refname, blob.path);
            let source = pending_ref_source(scan, &blob, kind, &key, &mut by_oid_path, parts)?;
            discovered.insert(key, restore_source_fingerprint(&source.fingerprint));
            pending.push(source);
        }
        scanned_groups.insert(
            scan.group.clone(),
            ScannedGroup {
                snapshot: scan.snapshot.clone(),
                discovered: SourceSetFingerprint::capture(&discovered),
            },
        );
    }
    Ok(())
}

/// One local worktree's event sources and the snapshot of their metadata.
struct LocalGroupScan {
    name: String,
    context: String,
    snapshot: String,
    /// Each source with its intake key, in scan order.
    sources: Vec<(WorkEventsSource, String)>,
    /// True when `sources` was not materialized because a sidecar group
    /// record proved the snapshot unchanged (#8121). Only the intake skip
    /// path may consume such a group; derivation needs real sources.
    verified_snapshot: bool,
    /// Sources this scan stands for: `sources.len()`, or the recorded
    /// count for a verified group.
    source_count: usize,
    /// The sidecar this scan writes once the group has been compared: until
    /// then the previous one says what the ledger folded (#8631).
    _sidecar: DeferredSidecar,
}

/// Saves the scanned bucket snapshots when dropped.
struct DeferredSidecar(Option<ShardBucketSnapshots>);

impl DeferredSidecar {
    /// Without what was read of the sidecar on disk, which a save does not need.
    fn save_later(mut self) -> Self {
        if let Some(snapshots) = self.0.as_mut() {
            snapshots.loaded = None;
        }
        self
    }

    /// Whether `group` stands as it did when this was scanned.
    fn finds_the_same(&self, group: &IntakeGroup) -> bool {
        let snapshots = self.0.as_ref();
        let record = snapshots.and_then(|snapshots| snapshots.pending_group.as_ref());
        record.is_some_and(|record| record.snapshot == group.snapshot)
    }

    /// Another scan took its place.
    fn forget(mut self) {
        self.0 = None;
    }
}

impl Drop for DeferredSidecar {
    fn drop(&mut self) {
        if let Some(snapshots) = self.0.take() {
            snapshots.save();
        }
    }
}

/// Evidence accepted for the discovery pass. A cached payload only defers
/// the read until the final file identity check.
#[derive(Clone, Copy)]
enum VerifiedGroupLookup<'a> {
    Intake(&'a HashMap<String, String>),
    Payloads(&'a LocalPayloads),
}

type GroupDiscoveryLookup<'a> = std::cell::Cell<Option<VerifiedGroupLookup<'a>>>;

/// Names of event files that Git wrote into a worktree when it was made, and
/// that need no stat: the history holds the one event each can be. Only the
/// incremental engine, which knows the history, names any. The other one
/// passes `None` and does not take over a scan that left them out either.
type CheckedOutShards = HashSet<String>;

fn worktree_group_scans<'a, 'known>(
    entries: &'a [crate::worktree_inventory::WorktreeEntry],
    shard_snapshots_dir: Option<&'a Path>,
    verified: Option<&'a GroupDiscoveryLookup<'known>>,
    checked_out: Option<&'a CheckedOutShards>,
) -> impl Iterator<Item = gwt_core::Result<LocalGroupScan>> + use<'a, 'known> {
    entries.iter().filter_map(move |entry| {
        scan_worktree_entry(entry, shard_snapshots_dir, verified, checked_out)
            .map(WorktreeEventScan::into_group)
            .transpose()
    })
}

fn validate_work_event_store_path(events_dir: &Path) -> gwt_core::Result<bool> {
    let mut managed_paths = events_dir.ancestors().take(3).collect::<Vec<_>>();
    managed_paths.reverse();
    for managed_path in managed_paths {
        match std::fs::symlink_metadata(managed_path) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(gwt_core::GwtError::Other(format!(
                    "work event shard store path is not a real directory: {}",
                    managed_path.display()
                )))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

/// What a scan found, in the order of the names in the event store.
enum ScanPart {
    /// The legacy log, or a shard outside of any bucket.
    Source(WorkEventsSource),
    /// A digest bucket: its name, its folder and its shards.
    Bucket(String, PathBuf, Arc<ShardScan>),
}

/// The outcome of scanning one worktree's event store (#8121).
struct WorktreeEventScan {
    parts: Vec<ScanPart>,
    /// What every source of the store carries.
    container: Option<Arc<WorkspaceExecutionContainerRef>>,
    /// Set when a sidecar group record short-circuited the scan: the
    /// group's sources are unchanged, so none were materialized.
    verified: Option<GroupScanRecord>,
    /// The intake group this worktree's sources belong to.
    group: String,
    /// The container context a group scan derives from its sources.
    context: String,
    /// Inputs a fresh group record is written from after a full scan.
    facts: Option<GroupScanFacts>,
    snapshots: ShardBucketSnapshots,
}

/// One worktree's event store as the incremental engine takes it in: a bucket
/// that did not change brings along what was made of it before (FR-005h).
struct IntakeGroup {
    snapshot: String,
    parts: Vec<ScanPart>,
    /// See [`LocalGroupScan::verified_snapshot`].
    verified_snapshot: bool,
    sidecar: DeferredSidecar,
}

impl WorktreeEventScan {
    fn source_count(&self) -> usize {
        let count = |part: &ScanPart| match part {
            ScanPart::Source(_) => 1,
            ScanPart::Bucket(_, _, shards) => shards.len(),
        };
        self.parts.iter().map(count).sum()
    }

    /// Every source on its own.
    fn sources(&mut self) -> Vec<WorkEventsSource> {
        let mut sources = Vec::with_capacity(self.source_count());
        for part in std::mem::take(&mut self.parts) {
            match part {
                ScanPart::Source(source) => sources.push(source),
                ScanPart::Bucket(_, dir, shards) => sources.extend(
                    shards
                        .iter()
                        .map(|shard| shard.source(&dir, self.container.clone())),
                ),
            }
        }
        sources
    }

    /// Keep what the scan found, for the next one to go by.
    fn record_group(&mut self, snapshot: &str, source_count: usize) {
        if let Some(facts) = self
            .facts
            .take()
            .filter(|f| f.settled && (f.bucket_count > 0 || f.flat_count > 0))
        {
            self.snapshots.record_group(GroupScanRecord {
                snapshot: snapshot.to_owned(),
                source_count,
                legacy: facts.legacy,
                events_dir: facts.events_dir,
                buckets_digest: facts.buckets_digest,
            });
        }
    }

    fn into_intake_group(mut self) -> Option<IntakeGroup> {
        let verified = self.verified.take();
        let verified_snapshot = verified.is_some();
        let snapshot = match verified {
            Some(record) => record.snapshot,
            None => {
                let source_count = self.source_count();
                if source_count == 0 {
                    self.snapshots.save();
                    return None;
                }
                let parts = self.parts.iter().map(|part| match part {
                    ScanPart::Source(source) => (source.key(), source.metadata.clone()),
                    ScanPart::Bucket(name, _, shards) => (name.clone(), shards.digest()),
                });
                let parts = parts.collect::<Vec<_>>();
                let parts = parts.iter().map(|(key, found)| (&**key, &**found));
                let snapshot = group_snapshot("local-buckets-v1", &self.context, parts);
                self.record_group(&snapshot, source_count);
                snapshot
            }
        };
        Some(IntakeGroup {
            snapshot,
            parts: self.parts,
            verified_snapshot,
            sidecar: DeferredSidecar(Some(self.snapshots)),
        })
    }

    fn into_group(mut self) -> Option<LocalGroupScan> {
        Some(if let Some(record) = self.verified {
            LocalGroupScan {
                name: self.group,
                context: self.context,
                snapshot: record.snapshot,
                sources: Vec::new(),
                verified_snapshot: true,
                source_count: record.source_count,
                _sidecar: DeferredSidecar(Some(self.snapshots)),
            }
        } else {
            let sources = self.sources();
            #[cfg(test)]
            MATERIALIZED_LOCAL_SOURCES.with(|rows| rows.set(rows.get() + sources.len()));
            if sources.is_empty() {
                self.snapshots.save();
                return None;
            }
            // One inventory entry owns the legacy log and every shard below its event store.
            let sources = sources
                .into_iter()
                .map(|source| {
                    let key = source.key();
                    (source, key)
                })
                .collect::<Vec<_>>();
            let snapshot = group_snapshot(
                "local-metadata-v1",
                &self.context,
                sources
                    .iter()
                    .map(|(source, key)| (key.as_str(), source.metadata.as_str())),
            );
            self.record_group(&snapshot, sources.len());
            LocalGroupScan {
                name: self.group,
                context: self.context,
                snapshot,
                source_count: sources.len(),
                sources,
                verified_snapshot: false,
                _sidecar: DeferredSidecar(Some(self.snapshots)),
            }
        })
    }
}

/// What a full scan observed, for the group record written beside the
/// bucket snapshots (#8121).
struct GroupScanFacts {
    legacy: Option<String>,
    events_dir: Option<ShardDirIdentity>,
    buckets_digest: String,
    /// Digest buckets the scan encountered.
    bucket_count: usize,
    /// Legacy flat shards listed directly in the events directory.
    /// A group record is written for a store that has buckets or flat
    /// shards: the events directory's identity covers the flat set
    /// exactly as it covers the bucket set (the same trust the flat
    /// scan memo already places in it), so a flat-only store can be
    /// short-circuited by directory stamps alone instead of stat-ing
    /// every shard on every cold start (#8121 round 10). Legacy-only
    /// stores (no events directory) keep their previous behavior.
    flat_count: usize,
    /// Every stamp behind the facts stood still past the settle window,
    /// so a record written from them cannot bless a same-tick publish.
    settled: bool,
}

/// Validates a sidecar group record against the live store with directory
/// stamps alone (#8121). Any doubt — a stamp that moved, an entry a full
/// scan would reject, a read error — returns None and the full scan runs
/// (and surfaces the error) instead.
fn verified_group_record(
    legacy_path: &Path,
    events_dir: &Path,
    group: &str,
    verified: Option<&GroupDiscoveryLookup<'_>>,
    snapshots: &mut ShardBucketSnapshots,
) -> Option<GroupScanRecord> {
    let (snapshot, count) = match verified?.get()? {
        VerifiedGroupLookup::Intake(stored) => (stored.get(group)?.as_str(), None),
        VerifiedGroupLookup::Payloads(cache) => {
            let (snapshot, count) = cache.group_snapshot(group)?;
            (snapshot, Some(count))
        }
    };
    let record = snapshots.group_record()?.clone();
    if record.snapshot != snapshot
        || record.source_count == 0
        || count.is_some_and(|count| count != record.source_count)
    {
        return None;
    }
    let legacy = match std::fs::symlink_metadata(legacy_path) {
        Ok(metadata) => Some(immutable_metadata_fingerprint(legacy_path, &metadata).ok()?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    if legacy != record.legacy {
        return None;
    }
    if !validate_work_event_store_path(events_dir).ok()? {
        return (record.events_dir.is_none()
            && record.buckets_digest == shard_buckets_digest(&BTreeMap::new()))
        .then_some(record);
    }
    let stamp = ShardDirStamp::of(&std::fs::symlink_metadata(events_dir).ok()?).ok()?;
    if !stamp.settled || Some(stamp.identity) != record.events_dir {
        return None;
    }
    buckets_stand_as(&record.buckets_digest, events_dir).then_some(record)
}

/// Whether the digest buckets of an event store still make up this digest.
fn buckets_stand_as(digest: &str, events_dir: &Path) -> bool {
    #[cfg(target_os = "macos")]
    let in_one_go = settled_buckets_in_one_go;
    #[cfg(not(target_os = "macos"))]
    let in_one_go = |_: &Path| None;
    buckets_stand_as_asked(digest, events_dir, in_one_go)
}

/// What `in_one_go` cannot say, or says otherwise, as on exFAT, is asked of each
/// bucket.
fn buckets_stand_as_asked(
    digest: &str,
    events_dir: &Path,
    in_one_go: impl FnOnce(&Path) -> Option<BTreeMap<String, ShardDirIdentity>>,
) -> bool {
    let stand = |buckets| shard_buckets_digest(&buckets) == digest;
    in_one_go(events_dir).is_some_and(stand) || settled_buckets(events_dir).is_some_and(stand)
}

/// The digest buckets of an event store, each as it stands. `None` when one of
/// them moved just now, or something is there that a full scan would reject.
fn settled_buckets(events_dir: &Path) -> Option<BTreeMap<String, ShardDirIdentity>> {
    let mut buckets = BTreeMap::new();
    for entry in std::fs::read_dir(events_dir).ok()? {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            if !is_work_event_bucket_name(&entry.file_name()) {
                return None;
            }
            let bucket_stamp =
                ShardDirStamp::of(&std::fs::symlink_metadata(entry.path()).ok()?).ok()?;
            if !bucket_stamp.settled {
                return None;
            }
            buckets.insert(
                entry.file_name().to_string_lossy().into_owned(),
                bucket_stamp.identity,
            );
        } else if !kind.is_file() {
            return None;
        }
    }
    Some(buckets)
}

/// [`settled_buckets`] from what macOS says of all entries in one go.
#[cfg(target_os = "macos")]
fn settled_buckets_in_one_go(events_dir: &Path) -> Option<BTreeMap<String, ShardDirIdentity>> {
    use folder_listing::ListedKind;
    let mut buckets = BTreeMap::new();
    for entry in folder_listing::list(events_dir)? {
        match entry.kind {
            ListedKind::Folder if is_work_event_bucket_name(&entry.name) => {
                let identity = ShardDirIdentity {
                    modified: entry.modified,
                    device: entry.device,
                    inode: entry.inode,
                    changed: entry.changed,
                };
                if !stood_still(identity.modified) {
                    return None;
                }
                buckets.insert(entry.name.to_string_lossy().into_owned(), identity);
            }
            ListedKind::File => {}
            ListedKind::Folder | ListedKind::Other => return None,
        }
    }
    Some(buckets)
}

/// Whether a shard directory last moved long enough ago to be memoised.
fn stood_still(modified: std::time::SystemTime) -> bool {
    std::time::SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= SHARD_DIR_MEMO_SETTLE)
}

/// The legacy log and every canonical event shard in each local worktree,
/// with the size/mtime identity the directory listing already returned. On
/// Windows `DirEntry::metadata` costs no extra system call; stat-ing every
/// file again was most of a scan over a few hundred worktrees (#4397).
/// Production scans go through `scan_worktree_entry` (via
/// `worktree_group_scans`); this wrapper remains for tests.
#[cfg(test)]
fn worktree_event_sources(
    entries: &[crate::worktree_inventory::WorktreeEntry],
    shard_snapshots_dir: Option<&Path>,
) -> gwt_core::Result<Vec<WorkEventsSource>> {
    let mut sources = Vec::new();
    for entry in entries {
        let mut scan = scan_worktree_entry(entry, shard_snapshots_dir, None, None)?;
        sources.append(&mut scan.sources());
        scan.snapshots.save();
    }
    Ok(sources)
}

/// The execution container every source of one worktree's event store carries.
fn worktree_container(
    entry: &crate::worktree_inventory::WorktreeEntry,
) -> Option<Arc<WorkspaceExecutionContainerRef>> {
    Some(Arc::new(WorkspaceExecutionContainerRef {
        branch: entry.branch.clone(),
        worktree_path: Some(entry.path.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    }))
}

/// The intake group one worktree's event store belongs to.
fn worktree_group_name(entry: &crate::worktree_inventory::WorktreeEntry) -> String {
    let events_dir = entry.path.join(EVENTS_TREE_DIR);
    source_group(&format!("{SOURCE_WORKTREE}{}", events_dir.display())).to_owned()
}

fn scan_worktree_entry(
    entry: &crate::worktree_inventory::WorktreeEntry,
    shard_snapshots_dir: Option<&Path>,
    verified: Option<&GroupDiscoveryLookup<'_>>,
    checked_out: Option<&CheckedOutShards>,
) -> gwt_core::Result<WorktreeEventScan> {
    scan_event_store(
        worktree_group_name(entry),
        worktree_container(entry),
        entry.path.join(EVENTS_TREE_PATH),
        entry.path.join(EVENTS_TREE_DIR),
        shard_snapshots_dir,
        verified,
        checked_out,
    )
}

/// Recovered events keep the branch they name. Nobody can tell any more where
/// they stood.
fn scan_recovered_events(
    events_dir: PathBuf,
    shard_snapshots_dir: &Path,
    verified: &GroupDiscoveryLookup<'_>,
) -> gwt_core::Result<Option<IntakeGroup>> {
    scan_event_store(
        SOURCE_RECOVERED.to_owned(),
        None,
        events_dir.with_extension("jsonl"),
        events_dir,
        Some(shard_snapshots_dir),
        Some(verified),
        None,
    )
    .map(WorktreeEventScan::into_intake_group)
}

fn scan_event_store(
    group: String,
    container: Option<Arc<WorkspaceExecutionContainerRef>>,
    legacy_path: PathBuf,
    events_dir: PathBuf,
    shard_snapshots_dir: Option<&Path>,
    verified: Option<&GroupDiscoveryLookup<'_>>,
    checked_out: Option<&CheckedOutShards>,
) -> gwt_core::Result<WorktreeEventScan> {
    let context = container_context(container.as_deref());
    let mut snapshots = ShardBucketSnapshots::default();
    if let Some(dir) = shard_snapshots_dir {
        snapshots.path = Some(shard_snapshot_path(dir, &group));
    }
    if let Some(record) =
        verified_group_record(&legacy_path, &events_dir, &group, verified, &mut snapshots)
    {
        return Ok(WorktreeEventScan {
            parts: Vec::new(),
            container,
            verified: Some(record),
            group,
            context,
            facts: None,
            snapshots,
        });
    }
    let mut parts = Vec::new();
    let mut facts = GroupScanFacts {
        legacy: None,
        events_dir: None,
        buckets_digest: shard_buckets_digest(&BTreeMap::new()),
        bucket_count: 0,
        flat_count: 0,
        settled: true,
    };
    match std::fs::symlink_metadata(&legacy_path) {
        Ok(metadata) => {
            let fingerprint = immutable_metadata_fingerprint(&legacy_path, &metadata)?;
            facts.legacy = Some(fingerprint.clone());
            parts.push(ScanPart::Source(WorkEventsSource {
                metadata: fingerprint,
                events_path: legacy_path,
                kind: WorkEventsSourceKind::Legacy,
                container: container.clone(),
            }));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if validate_work_event_store_path(&events_dir)? {
        // The events directory is always listed to find its buckets; its memo
        // only spares the stat of each legacy flat shard. The stamp is taken
        // before the listing so a shard published meanwhile moves past it.
        let flat_stamp = ShardDirStamp::of(&std::fs::symlink_metadata(&events_dir)?)?;
        facts.events_dir = Some(flat_stamp.identity);
        facts.settled = flat_stamp.settled;
        let flat_memo = memoized_shard_dir(&events_dir, flat_stamp, checked_out);
        let mut flat_scanned = Vec::new();
        let mut buckets = BTreeMap::new();
        let mut store_entries = std::fs::read_dir(&events_dir)?.collect::<Result<Vec<_>, _>>()?;
        store_entries.sort_by_key(std::fs::DirEntry::file_name);
        for store_entry in store_entries {
            let file_type = store_entry.file_type()?;
            if file_type.is_file() {
                if is_ignorable_work_event_store_entry(&store_entry.path()) {
                    continue;
                }
                facts.flat_count += 1;
                let mut found = |shard: &ScannedShard| {
                    let source = shard.source(&events_dir, container.clone());
                    parts.push(ScanPart::Source(source));
                };
                match &flat_memo {
                    Some(memo) => {
                        let name = store_entry.file_name();
                        match memo.binary_search_by(|shard| (*shard.name).cmp(name.as_os_str())) {
                            Ok(index) => found(&memo[index]),
                            // Listed but absent from the memo: a shard that
                            // appeared without moving the directory mtime
                            // (timestamp granularity). Stat it as an unmemoised
                            // scan would; the memo is rebuilt once the mtime moves.
                            Err(_) => {
                                if let Some(shard) = scanned_shard(&store_entry, None)? {
                                    found(&shard);
                                }
                            }
                        }
                    }
                    None => {
                        if let Some(shard) = scanned_shard(&store_entry, None)? {
                            found(&shard);
                            flat_scanned.push(shard);
                        }
                    }
                }
                continue;
            }
            if !file_type.is_dir() || !is_work_event_bucket_name(&store_entry.file_name()) {
                return Err(gwt_core::GwtError::Other(format!(
                    "work event shard store entry is neither a legacy flat shard nor a digest bucket: {}",
                    store_entry.path().display()
                )));
            }
            let name = store_entry.file_name().to_string_lossy().into_owned();
            let dir = store_entry.path();
            let (bucket_stamp, shards) =
                scan_bucket_shards(&name, &dir, &mut snapshots, checked_out)?;
            facts.settled &= bucket_stamp.settled;
            buckets.insert(name.clone(), bucket_stamp.identity);
            parts.push(ScanPart::Bucket(name, dir, shards));
        }
        if flat_memo.is_none() {
            memoize_shard_dir(&events_dir, flat_stamp, flat_scanned);
        }
        facts.bucket_count = buckets.len();
        facts.buckets_digest = shard_buckets_digest(&buckets);
    }
    Ok(WorktreeEventScan {
        parts,
        container,
        verified: None,
        group,
        context,
        facts: Some(facts),
        snapshots,
    })
}

/// One digest bucket's shards. While the bucket's mtime is unchanged they come
/// from the memo, with neither a listing nor a stat per shard.
fn scan_bucket_shards(
    bucket_name: &str,
    bucket_dir: &Path,
    snapshots: &mut ShardBucketSnapshots,
    checked_out: Option<&CheckedOutShards>,
) -> gwt_core::Result<(ShardDirStamp, Arc<ShardScan>)> {
    // Taken before the listing so a shard published meanwhile moves past it.
    // Stat the bucket itself: on Windows the parent listing's copy of a
    // directory's timestamps can lag behind.
    let stamp = ShardDirStamp::of(&std::fs::symlink_metadata(bucket_dir)?)?;
    let known = memoized_shard_dir(bucket_dir, stamp, checked_out).or_else(|| {
        snapshots
            .take_bucket(bucket_name, stamp)
            .filter(|shards| usable_scan(shards, checked_out))
            .map(|cached| memoize_shard_dir(bucket_dir, stamp, cached))
    });
    let (shards, scanned_now) = match known {
        Some(shards) => (shards, false),
        None => {
            let mut bucket_entries =
                std::fs::read_dir(bucket_dir)?.collect::<Result<Vec<_>, _>>()?;
            bucket_entries.sort_by_key(std::fs::DirEntry::file_name);
            let mut scanned = Vec::new();
            for entry in bucket_entries {
                if !entry.file_type()?.is_file() {
                    return Err(gwt_core::GwtError::Other(format!(
                        "work event bucket entry is not a regular file: {}",
                        entry.path().display()
                    )));
                }
                if is_ignorable_work_event_store_entry(&entry.path()) {
                    continue;
                }
                if let Some(shard) = scanned_shard(&entry, checked_out)? {
                    scanned.push(shard);
                }
            }
            (memoize_shard_dir(bucket_dir, stamp, scanned), true)
        }
    };
    snapshots.record(bucket_name.to_owned(), stamp, &shards, scanned_now);
    Ok((stamp, shards))
}

/// Stats one listed shard, unless Git just wrote it; `None` when it was removed
/// since the listing.
fn scanned_shard(
    entry: &std::fs::DirEntry,
    checked_out: Option<&CheckedOutShards>,
) -> gwt_core::Result<Option<ScannedShard>> {
    let name = entry.file_name();
    if checked_out.is_some_and(|names| name.to_str().is_some_and(|name| names.contains(name))) {
        return Ok(Some(ScannedShard {
            name: name.into(),
            stat: None,
        }));
    }
    #[cfg(test)]
    WORK_EVENT_SHARD_STATS.with(|stats| stats.set(stats.get() + 1));
    let metadata = match entry.metadata() {
        Ok(metadata) => metadata,
        // Unix stats here; a shard removed since the listing is simply gone.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let stat = immutable_metadata_identity(&entry.path(), &metadata)?;
    Ok(Some(ScannedShard {
        name: name.into(),
        stat: Some(stat),
    }))
}

/// How long a shard directory's mtime must have stood still before a scan of
/// it is memoised. A shard published in the same timestamp tick as the listing
/// would leave the mtime where the memo recorded it and stay invisible; two
/// seconds covers the coarsest tick in use.
const SHARD_DIR_MEMO_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// Directories memoised before the memo is dropped wholesale: about 500
/// worktrees with every digest bucket in use.
const MAX_MEMOIZED_SHARD_DIRS: usize = 131_072;

/// Shards memoised before the memo is dropped wholesale, about 100 MB of them.
/// A project of 800 worktrees can hold seven million; the sidecar of each
/// worktree answers for what the memo let go.
const MAX_MEMOIZED_SHARDS: usize = 2_000_000;

/// One shard as a full scan of its directory left it: the file name and the
/// size/mtime behind its `immutable-metadata-v1` fingerprint.
struct ScannedShard {
    name: Arc<std::ffi::OsStr>,
    /// `None` for one of [`CheckedOutShards`].
    stat: Option<(u64, std::time::Duration)>,
}

/// In place of the metadata of a shard that was not looked at.
const CHECKED_OUT_SHARD: &str = "checked-out-shard-v1";

/// The size a sidecar gives a shard that was not looked at. No file has it, so
/// an older gwt opens the file.
const CHECKED_OUT_SHARD_LEN: u64 = u64::MAX;

fn usable_scan(shards: &[ScannedShard], checked_out: Option<&CheckedOutShards>) -> bool {
    checked_out.is_some() || shards.iter().all(|shard| shard.stat.is_some())
}

impl ScannedShard {
    fn source(
        &self,
        dir: &Path,
        container: Option<Arc<WorkspaceExecutionContainerRef>>,
    ) -> WorkEventsSource {
        WorkEventsSource {
            events_path: dir.join(&*self.name),
            kind: WorkEventsSourceKind::Shard,
            container,
            metadata: self.stat.map_or_else(
                || CHECKED_OUT_SHARD.to_owned(),
                |(len, modified)| immutable_metadata_fingerprint_of(len, modified),
            ),
        }
    }
}

/// The shards of one directory, and what was made of them. Both stand for as
/// long as the scan does: another scan is another value.
#[derive(Default)]
struct ShardScan {
    shards: Vec<ScannedShard>,
    digest: OnceLock<String>,
    /// The events of all shards, and the numbering that they belong to.
    held: Mutex<Option<(u64, Arc<[EntryId]>)>>,
}

impl From<Vec<ScannedShard>> for ShardScan {
    fn from(shards: Vec<ScannedShard>) -> Self {
        Self {
            shards,
            ..Self::default()
        }
    }
}

impl std::ops::Deref for ShardScan {
    type Target = [ScannedShard];

    fn deref(&self) -> &Self::Target {
        &self.shards
    }
}

impl ShardScan {
    /// Equal digests mean the same names with the same metadata.
    fn digest(&self) -> String {
        let digest = || {
            let mut hasher = Sha256::new();
            for shard in &self.shards {
                hasher.update(shard.name.as_encoded_bytes());
                // No name holds a zero.
                hasher.update([0, u8::from(shard.stat.is_some())]);
                if let Some((len, modified)) = shard.stat {
                    hasher.update(len.to_le_bytes());
                    hasher.update(modified.as_nanos().to_le_bytes());
                }
            }
            format!("{:x}", hasher.finalize())
        };
        self.digest.get_or_init(digest).clone()
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<(u64, Arc<[EntryId]>)>> {
        (self.held.lock()).unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A shard directory's mtime, read before the directory is listed, and whether
/// a scan started at that moment may be memoised under it.
#[derive(Clone, Copy)]
struct ShardDirStamp {
    identity: ShardDirIdentity,
    settled: bool,
}

/// The directory must still be the same directory, including after an atomic
/// replacement that preserves the old mtime.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ShardDirIdentity {
    modified: std::time::SystemTime,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
}

impl ShardDirStamp {
    fn of(metadata: &std::fs::Metadata) -> std::io::Result<Self> {
        if !metadata.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "work event shard directory was replaced while scanning",
            ));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let modified = metadata.modified()?;
        Ok(Self {
            identity: ShardDirIdentity {
                modified,
                #[cfg(unix)]
                device: metadata.dev(),
                #[cfg(unix)]
                inode: metadata.ino(),
                #[cfg(unix)]
                changed: (metadata.ctime(), metadata.ctime_nsec()),
                #[cfg(not(unix))]
                created: metadata.created().ok(),
            },
            settled: stood_still(modified),
        })
    }
}

type ShardDirScan = (ShardDirIdentity, Arc<ShardScan>);

/// Process-wide memo of shard directory scans (#8121). Shards are immutable:
/// publishing one creates a file, which moves its directory's mtime, so an
/// unchanged mtime means the previous scan's shards still stand. That trusts
/// an earlier validated scan exactly as an unchanged group snapshot does.
#[derive(Default)]
struct ShardDirMemo {
    dirs: HashMap<PathBuf, ShardDirScan>,
    /// Shard file names, shared by every worktree that holds the same shard.
    names: HashSet<Arc<std::ffi::OsStr>>,
    /// Shards in all of `dirs`.
    shards: usize,
}

impl ShardDirMemo {
    fn make_room(&mut self, dir: &Path, shards: usize, max_dirs: usize, max_shards: usize) {
        if let Some((_, replaced)) = self.dirs.remove(dir) {
            self.shards -= replaced.len();
        }
        if self.dirs.len() >= max_dirs || self.shards + shards > max_shards {
            *self = Self::default();
        }
    }
}

fn shard_dir_memo() -> std::sync::MutexGuard<'static, ShardDirMemo> {
    static MEMO: OnceLock<Mutex<ShardDirMemo>> = OnceLock::new();
    MEMO.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn memoized_shard_dir(
    dir: &Path,
    stamp: ShardDirStamp,
    checked_out: Option<&CheckedOutShards>,
) -> Option<Arc<ShardScan>> {
    let memo = shard_dir_memo();
    let (identity, shards) = memo.dirs.get(dir)?;
    (*identity == stamp.identity && usable_scan(shards, checked_out)).then(|| Arc::clone(shards))
}

fn memoize_shard_dir(
    dir: &Path,
    stamp: ShardDirStamp,
    mut shards: Vec<ScannedShard>,
) -> Arc<ShardScan> {
    if !stamp.settled {
        return Arc::new(shards.into());
    }
    let mut guard = shard_dir_memo();
    let memo = &mut *guard;
    memo.make_room(
        dir,
        shards.len(),
        MAX_MEMOIZED_SHARD_DIRS,
        MAX_MEMOIZED_SHARDS,
    );
    memo.shards += shards.len();
    for shard in &mut shards {
        if let Some(shared) = memo.names.get(&shard.name) {
            shard.name = Arc::clone(shared);
        } else {
            memo.names.insert(Arc::clone(&shard.name));
        }
    }
    let shards = Arc::new(ShardScan::from(shards));
    memo.dirs
        .insert(dir.to_path_buf(), (stamp.identity, Arc::clone(&shards)));
    shards
}

const SHARD_BUCKET_SNAPSHOT_VERSION: u32 = 2;

#[derive(serde::Serialize, serde::Deserialize)]
struct ShardBucketSnapshotFile<Name> {
    version: u32,
    buckets: BTreeMap<String, ShardBucketSnapshot<Name>>,
    /// The last field: see [`group_record_at_the_end`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<GroupScanRecord>,
}

/// The scan of one worktree's whole group, recorded beside its bucket
/// snapshots (#8121): the group snapshot the scan produced, and the stamps
/// that prove it again next time — the legacy log's metadata fingerprint,
/// the events directory's identity (which covers the flat shards and the
/// bucket set, the same trust the flat scan memo already places in it),
/// and a digest of every bucket's identity (which covers each bucket's
/// shards). When every stamp still matches, the group's sources are known
/// to be unchanged without decoding a single shard descriptor.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct GroupScanRecord {
    snapshot: String,
    source_count: usize,
    legacy: Option<String>,
    events_dir: Option<ShardDirIdentity>,
    buckets_digest: String,
}

fn shard_buckets_digest(buckets: &BTreeMap<String, ShardDirIdentity>) -> String {
    content_fingerprint(
        &buckets
            .iter()
            .map(|(name, identity)| {
                format!(
                    "{name}\0{}",
                    serde_json::to_string(identity).unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ShardBucketSnapshot<Name> {
    identity: ShardDirIdentity,
    /// Basename, size, and mtime in nanoseconds since the Unix epoch.
    shards: Vec<(Name, u64, u128)>,
}

/// Cache one worktree at a time. The existing process memo remains the first
/// lookup, so a warm scan need not read or decode the sidecar.
#[derive(Default)]
struct ShardBucketSnapshots {
    path: Option<PathBuf>,
    loaded: Option<BTreeMap<String, ShardBucketSnapshot<String>>>,
    loaded_group: Option<GroupScanRecord>,
    pending_group: Option<GroupScanRecord>,
    scanned: BTreeMap<String, ShardDirScan>,
    changed: bool,
}

fn shard_snapshot_path(dir: &Path, group: &str) -> PathBuf {
    dir.join(format!("{}.json", content_fingerprint(group)))
}

/// What tells one written sidecar from the next. Windows has no change time to
/// go by, but a header is only ever a claim that the live stamps must confirm,
/// so an old one costs a scan and never an event.
fn group_header_identity(metadata: &std::fs::Metadata) -> Option<[u8; 32]> {
    if cfg!(unix) {
        return local_payloads::file_identity(metadata);
    }
    let (len, modified) = (metadata.len(), metadata.modified().ok()?);
    let modified = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(Sha256::digest(format!("{len}:{}", modified.as_nanos())).into())
}

/// The group record of a sidecar, which ends with it: megabytes of shards come
/// before, and the first pass of a start asks the sidecar of every worktree
/// (#8631). `None` where the file does not look like that.
fn group_record_at_the_end(mut file: &std::fs::File) -> Option<GroupScanRecord> {
    use std::io::{Read, Seek, SeekFrom};
    const LONGER_THAN_A_RECORD: u64 = 4096;
    let version = format!("{{\"version\":{SHARD_BUCKET_SNAPSHOT_VERSION},");
    let mut start = vec![0; version.len()];
    file.read_exact(&mut start).ok()?;
    if start != version.as_bytes() {
        return None;
    }
    let length = file.metadata().ok()?.len();
    let end = SeekFrom::Start(length.saturating_sub(LONGER_THAN_A_RECORD));
    file.seek(end).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    // Within a string the quotes would have a backslash.
    let key = b",\"group\":";
    let at = bytes.windows(key.len()).rposition(|found| found == key)?;
    serde_json::from_slice(bytes[at + key.len()..].strip_suffix(b"}")?).ok()
}

/// Whether a scan of this worktree was ever kept whole. A directory is kept
/// only once it stood still, and Git has just written those of a new worktree.
fn was_scanned_at_rest(dir: &Path, group: &str) -> bool {
    let mut snapshots = ShardBucketSnapshots {
        path: Some(shard_snapshot_path(dir, group)),
        ..Default::default()
    };
    snapshots.group_record().is_some()
}

impl ShardBucketSnapshots {
    fn ensure_loaded(&mut self) {
        if self.loaded.is_some() {
            return;
        }
        let mut buckets = BTreeMap::new();
        let mut group = None;
        if let Some(path) = self.path.as_ref() {
            #[cfg(test)]
            WORK_EVENT_BUCKET_DECODES.with(|count| count.set(count.get() + 1));
            if let Some(file) = std::fs::read(path)
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<ShardBucketSnapshotFile<String>>(&bytes).ok()
                })
                .filter(|snapshot| snapshot.version == SHARD_BUCKET_SNAPSHOT_VERSION)
            {
                buckets = file.buckets;
                group = file.group;
            }
        }
        self.loaded = Some(buckets);
        self.loaded_group = group;
    }

    /// The group record the sidecar holds, if it holds a current-version one.
    fn group_record(&mut self) -> Option<&GroupScanRecord> {
        // A verified group uses only its stamp, even when the snapshot holds
        // tens of thousands of descriptors. Decode those only on a full scan.
        #[derive(serde::Deserialize)]
        struct Header {
            version: u32,
            group: Option<GroupScanRecord>,
        }
        use std::io::{Read, Seek};
        // Reuse just this header, never the result of checking the live buckets.
        type Headers = HashMap<PathBuf, ([u8; 32], GroupScanRecord)>;
        static HEADERS: OnceLock<Mutex<Headers>> = OnceLock::new();
        const MAX_HEADERS: usize = 4096;
        let headers = || {
            HEADERS
                .get_or_init(Default::default)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let path = self.path.as_ref()?;
        let file = std::fs::File::open(path).ok()?;
        let identity = || {
            file.metadata()
                .ok()
                .and_then(|metadata| group_header_identity(&metadata))
        };
        let before = identity();
        if let Some(stamp) = before {
            if let Some((_, record)) = headers().get(path).filter(|(saved, _)| *saved == stamp) {
                return Some(self.loaded_group.insert(record.clone()));
            }
        }
        #[cfg(test)]
        GROUP_HEADER_READS.set(GROUP_HEADER_READS.get() + 1);
        let record = group_record_at_the_end(&file).or_else(|| {
            let mut bytes = Vec::new();
            (&file).rewind().ok()?;
            (&file).read_to_end(&mut bytes).ok()?;
            let header: Header = serde_json::from_slice(&bytes).ok()?;
            (header.version == SHARD_BUCKET_SNAPSHOT_VERSION).then_some(header.group?)
        })?;
        if let Some(stamp) = before.filter(|_| identity() == before) {
            let mut cache = headers();
            if cache.len() >= MAX_HEADERS && !cache.contains_key(path) {
                cache.clear();
            }
            cache.insert(path.clone(), (stamp, record.clone()));
        }
        self.loaded_group = Some(record);
        self.loaded_group.as_ref()
    }

    fn record_group(&mut self, record: GroupScanRecord) {
        if self.path.is_none() {
            return;
        }
        if self.loaded_group.as_ref() != Some(&record)
            && self.pending_group.as_ref() != Some(&record)
        {
            self.changed = true;
        }
        self.pending_group = Some(record);
    }

    fn take_bucket(&mut self, bucket: &str, stamp: ShardDirStamp) -> Option<Vec<ScannedShard>> {
        self.path.as_ref().filter(|_| stamp.settled)?;
        self.ensure_loaded();
        let saved = self.loaded.as_mut()?;
        let bucket = saved.remove(bucket)?;
        if bucket.identity != stamp.identity
            || bucket.shards.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        {
            return None;
        }
        bucket
            .shards
            .into_iter()
            .map(|(name, len, nanos)| {
                let name = std::ffi::OsString::from(name);
                if Path::new(&name).file_name() != Some(name.as_os_str()) {
                    return None;
                }
                let seconds = u64::try_from(nanos / 1_000_000_000).ok()?;
                let modified = std::time::Duration::new(seconds, (nanos % 1_000_000_000) as u32);
                Some(ScannedShard {
                    name: name.into(),
                    stat: (len != CHECKED_OUT_SHARD_LEN).then_some((len, modified)),
                })
            })
            .collect()
    }

    fn record(
        &mut self,
        bucket: String,
        stamp: ShardDirStamp,
        shards: &Arc<ShardScan>,
        scanned_now: bool,
    ) {
        if self.path.is_some() && stamp.settled {
            self.changed |= scanned_now;
            self.scanned
                .insert(bucket, (stamp.identity, Arc::clone(shards)));
        }
    }

    fn save(self) {
        let Some(path) = self.path.filter(|_| self.changed) else {
            return;
        };
        let buckets = self
            .scanned
            .iter()
            .filter_map(|(name, (identity, shards))| {
                let shards = shards
                    .iter()
                    .map(|shard| {
                        let (len, modified) = shard
                            .stat
                            .unwrap_or((CHECKED_OUT_SHARD_LEN, std::time::Duration::ZERO));
                        Some((shard.name.to_str()?, len, modified.as_nanos()))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some((
                    name.clone(),
                    ShardBucketSnapshot {
                        identity: *identity,
                        shards,
                    },
                ))
            })
            .collect();
        if let Ok(bytes) = serde_json::to_vec(&ShardBucketSnapshotFile {
            version: SHARD_BUCKET_SNAPSHOT_VERSION,
            buckets,
            group: self.pending_group.clone().or(self.loaded_group),
        }) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(error) = gwt_core::atomic_file::write_atomic(&path, &bytes) {
                tracing::debug!(%error, path = %path.display(), "work event bucket snapshot write failed");
            }
        }
    }
}

fn is_work_event_bucket_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.len() == 2
            && name
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// An entry that is no event: a writer's own temporary file, or the marker a
/// file manager leaves in every folder it shows.
fn is_ignorable_work_event_store_entry(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if matches!(name, ".DS_Store" | "Thumbs.db") {
        return true;
    }
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some((hash, suffix)) = rest.split_once(".jsonl.create-") else {
        return false;
    };
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && !suffix.is_empty()
}

#[derive(Debug, Clone)]
struct WorkEventsSource {
    events_path: PathBuf,
    kind: WorkEventsSourceKind,
    container: Option<Arc<WorkspaceExecutionContainerRef>>,
    /// Size/mtime identity from the scan (`immutable-metadata-v1:…`).
    metadata: String,
}

impl WorkEventsSource {
    fn key(&self) -> String {
        format!("{SOURCE_WORKTREE}{}", self.events_path.display())
    }

    /// The size in the metadata. `None` for one of [`CheckedOutShards`].
    fn stat_len(&self) -> Option<u64> {
        self.metadata.split(':').nth(1)?.parse().ok()
    }
}

fn origin_ref_execution_container(refname: &str) -> Option<WorkspaceExecutionContainerRef> {
    let branch = refname.strip_prefix("refs/remotes/origin/")?.trim();
    if branch.is_empty() || branch == "HEAD" {
        return None;
    }
    Some(WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    })
}

/// The intake group of a source key (see `work_events_intake_group_of`).
fn source_group(key: &str) -> &str {
    work_events_intake_group_of(key).unwrap_or(SOURCE_WORKTREE)
}

/// The name of an event's own file. It is the digest of the event's id, and
/// the file never changes once written, so wherever a source holds that name it
/// holds that event.
fn event_shard_name(suffix: &str) -> Option<&str> {
    let name = suffix.rsplit(['/', '\\']).next()?;
    let digest = name.strip_suffix(".jsonl")?;
    (digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then_some(name)
}

/// Whether a worktree or branch that is gone took no event with it. Both go
/// away in ordinary work once their events are merged. One that still exists
/// but lost a file is damage, and so is an event no other source holds.
fn vanished_group_is_held_elsewhere(
    group: &str,
    sources: &BTreeMap<String, String>,
    available: &HashMap<(&str, &str), &[u8; 32]>,
    held_shards: &HashSet<&str>,
) -> bool {
    let vanished = match group.strip_prefix(SOURCE_WORKTREE) {
        Some(path) => Path::new(path).try_exists().is_ok_and(|exists| !exists),
        None => !available.keys().any(|(current, _)| *current == group),
    };
    vanished
        && sources.keys().all(|key| {
            SourceKey::split(key)
                .and_then(|(_, suffix)| event_shard_name(suffix))
                .is_some_and(|name| held_shards.contains(name))
        })
}

// Only substitute an absent worktree as a whole. Replay the original
// container context against the new files, keeping branch, relative names,
// size and mtime in the proof. A live checkout or a ref is never an alias.
fn relocated_event_group(
    old_group: &str,
    sources: &BTreeMap<String, String>,
    inventory: &[crate::worktree_inventory::WorktreeEntry],
    available: &HashMap<(&str, &str), &[u8; 32]>,
    known: &[String],
) -> Option<String> {
    let old = Path::new(old_group.strip_prefix(SOURCE_WORKTREE)?);
    if !old.is_absolute() || old.try_exists().ok()? || sources.is_empty() {
        return None;
    }
    let mut matches = inventory.iter().filter_map(|entry| {
        entry
            .branch
            .as_deref()
            .filter(|branch| !branch.is_empty())?;
        let group = format!("{SOURCE_WORKTREE}{}", entry.path.display());
        if known.contains(&group) {
            return None;
        }
        let mut container = (*worktree_container(entry)?).clone();
        let current = container_context(Some(&container));
        container.worktree_path = Some(old.to_owned());
        let previous = container_context(Some(&container));
        for (key, recorded) in sources {
            let (original, suffix) = SourceKey::split(key)?;
            if original != old_group {
                return None;
            }
            let actual = available.get(&(group.as_str(), suffix))?;
            let path = PathBuf::from(format!("{}{suffix}", entry.path.display()));
            let metadata = std::fs::symlink_metadata(&path).ok()?;
            let raw = immutable_metadata_fingerprint(&path, &metadata).ok()?;
            if **actual != compact_source_fingerprint_in_context(&raw, &current)
                || source_fingerprint_in_context(&raw, &previous) != *recorded
            {
                return None;
            }
        }
        Some(group)
    });
    let group = matches.next()?;
    matches.next().is_none().then_some(group)
}

fn container_context(container: Option<&WorkspaceExecutionContainerRef>) -> String {
    container
        .map(|container| {
            serde_json::to_string(container)
                .unwrap_or_else(|_| "container-serialization-error".into())
        })
        .unwrap_or_else(|| "no-container".to_string())
}

#[cfg(test)]
fn source_fingerprint(
    raw_fingerprint: &str,
    container: Option<&WorkspaceExecutionContainerRef>,
) -> String {
    source_fingerprint_in_context(raw_fingerprint, &container_context(container))
}

fn source_fingerprint_in_context(raw_fingerprint: &str, context: &str) -> String {
    restore_source_fingerprint(&compact_source_fingerprint_in_context(
        raw_fingerprint,
        context,
    ))
}

fn compact_source_fingerprint_in_context(raw_fingerprint: &str, context: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(SOURCE_CONTEXT_FINGERPRINT_VERSION);
    hash.update(b"\n");
    hash.update(raw_fingerprint);
    hash.update(b"\n");
    hash.update(context);
    hash.finalize().into()
}

/// Identity of one group's scan: equal snapshots mean the group's sources
/// and their fingerprints are unchanged, so none of them is derived again.
fn group_snapshot<'a>(
    kind: &str,
    context: &str,
    parts: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> String {
    let mut hasher = Sha256::new();
    for field in [SOURCE_CONTEXT_FINGERPRINT_VERSION, kind, context] {
        hasher.update(field.as_bytes());
        hasher.update(b"\n");
    }
    for (key, raw_fingerprint) in parts {
        hasher.update(key.as_bytes());
        hasher.update(b"\0");
        hasher.update(raw_fingerprint.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// Identity of the set of groups holding sources. Only "was anything held
/// before" is read from it, when a rebuild finds no source at all.
fn group_list_fingerprint(groups: &BTreeMap<String, (String, bool)>) -> String {
    content_fingerprint(
        &groups
            .iter()
            .filter(|(_, (_, holds_sources))| *holds_sources)
            .map(|(name, (snapshot, _))| format!("{name}\0{snapshot}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn immutable_metadata_fingerprint(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> gwt_core::Result<String> {
    let (len, modified) = immutable_metadata_identity(path, metadata)?;
    Ok(immutable_metadata_fingerprint_of(len, modified))
}

fn immutable_metadata_fingerprint_of(len: u64, modified: std::time::Duration) -> String {
    format!("immutable-metadata-v1:{len}:{}", modified.as_nanos())
}

/// The size and mtime (since the Unix epoch) that identify an immutable source.
fn immutable_metadata_identity(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> gwt_core::Result<(u64, std::time::Duration)> {
    if !metadata.file_type().is_file() {
        return Err(gwt_core::GwtError::Other(format!(
            "immutable Work event shard is not a regular file: {}",
            path.display()
        )));
    }
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| {
            gwt_core::GwtError::Other(format!(
                "immutable Work event shard has an invalid modified time {}: {error}",
                path.display()
            ))
        })?;
    Ok((metadata.len(), modified))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_source_differences_separate_changed_from_missing_sources() {
        let known = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(key, fingerprint)| (key.to_string(), fingerprint.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let previous = known(&[("a", "1"), ("b", "2"), ("c", "3")]);
        // An added source is not a difference of a known one.
        let same = known(&[("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")]);
        assert_eq!(known_source_differences(&previous, &same), (0, 0));
        let differs = known(&[("a", "1"), ("b", "9")]);
        assert_eq!(known_source_differences(&previous, &differs), (1, 1));
    }

    #[test]
    fn rebuild_loader_transfers_ref_source_allocations() {
        let mut parts = HashSet::new();
        let key = SourceKey::capture(
            "ref:refs/remotes/origin/main:.gwt/work/events.jsonl",
            &mut parts,
        );
        let fingerprint =
            compact_source_fingerprint(&source_fingerprint_in_context("raw", "context"));
        let group_allocation = Arc::clone(&key.group);
        let suffix_allocation = Arc::clone(&key.suffix);
        let pending = vec![PendingWorkEventsSource {
            key,
            fingerprint,
            content: Arc::from("ref content"),
            container: None,
            reload: ReloadProof::Git,
        }];

        let (contents, fingerprints) = load_pending_sources_for_rebuild(
            pending,
            &[],
            None,
            &mut parts,
            None,
            None,
            &mut LocalRebuildFold {
                stored_snapshots: &HashMap::new(),
                snapshots: BTreeMap::new(),
                replayed: BTreeMap::new(),
            },
        )
        .unwrap();

        assert_eq!(contents.len(), 1);
        assert_eq!(fingerprints.len(), 1);
        assert!(Arc::ptr_eq(&fingerprints[0].0.group, &group_allocation));
        assert!(Arc::ptr_eq(&fingerprints[0].0.suffix, &suffix_allocation));
        assert_eq!(fingerprints[0].1, fingerprint);
    }

    #[test]
    fn pending_source_metadata_shares_alias_text_and_round_trips() {
        let mut parts = HashSet::new();
        let first_key = r"worktree:C:\repo\one\.gwt\work\events\ab\abcd.jsonl";
        let second_key = r"worktree:C:\repo\two\.gwt\work\events\ab\abcd.jsonl";
        let first = SourceKey::capture(first_key, &mut parts);
        let second = SourceKey::capture(second_key, &mut parts);
        let repeated = SourceKey::capture(first_key, &mut parts);
        assert!(
            Arc::ptr_eq(&first.suffix, &second.suffix),
            "aliases must share the shard suffix"
        );
        assert!(
            Arc::ptr_eq(&first.group, &repeated.group),
            "sources must share the group prefix"
        );
        assert_eq!(first.restore(), first_key);
        assert_eq!(second.restore(), second_key);
        let ref_key = "ref:refs/remotes/origin/topic:.gwt/work/events/ab/abcd.jsonl";
        assert_eq!(SourceKey::capture(ref_key, &mut parts).restore(), ref_key);
        let original = source_fingerprint_in_context("raw", "context");
        let compact = compact_source_fingerprint(&original);
        assert_eq!(restore_source_fingerprint(&compact), original);
        assert!(source_fingerprint_matches(&compact, &original));
        assert!(!source_fingerprint_matches(
            &compact,
            &original.to_uppercase()
        ));
        assert!(!source_fingerprint_matches(
            &compact,
            "legacy-arbitrary-fingerprint"
        ));
    }

    #[test]
    fn scanned_source_fingerprints_do_not_retain_source_paths() {
        let mut sources = (0..512)
            .map(|index| {
                (
                    format!("worktree:/repo/.gwt/work/events/{index}.jsonl"),
                    "fp".into(),
                )
            })
            .collect::<BTreeMap<String, String>>();
        let scanned = SourceSetFingerprint::capture(&sources);
        assert!(
            !std::mem::needs_drop::<SourceSetFingerprint>(),
            "each scanned group must retain only fixed-size metadata"
        );
        assert!(scanned.matches(&sources));
        sources.insert(
            "worktree:/repo/.gwt/work/events/0.jsonl".into(),
            "changed".into(),
        );
        assert!(!scanned.matches(&sources));
        assert_ne!(
            SourceSetFingerprint::capture(&BTreeMap::from([("a".into(), "bc".into())])),
            SourceSetFingerprint::capture(&BTreeMap::from([("ab".into(), "c".into())])),
            "field lengths must distinguish identical concatenated bytes"
        );
    }

    #[test]
    fn worktree_group_discovery_is_lazy_between_worktrees() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let entries = ["first", "later"].map(|name| crate::worktree_inventory::WorktreeEntry {
            id: name.into(),
            kind: crate::worktree_inventory::WorktreeEntryKind::Workspace,
            path: temp.path().join(name),
            label: name.into(),
            branch: Some(name.into()),
            is_active: false,
        });
        std::fs::create_dir_all(entries[0].path.join(".gwt/work")).unwrap();
        std::fs::write(entries[0].path.join(EVENTS_TREE_PATH), "first payload").unwrap();
        let mut scans = worktree_group_scans(&entries, None, None, None);
        // The iterator must not inspect the later worktree while retaining the first.
        std::fs::create_dir_all(entries[1].path.join(".gwt")).unwrap();
        std::fs::write(entries[1].path.join(".gwt/work"), "invalid managed parent").unwrap();
        let first = scans
            .next()
            .expect("first group")
            .expect("valid first worktree");
        assert_eq!(first.sources.len(), 1);
        drop(first);
        assert!(scans.next().expect("later scan").is_err());
    }

    #[test]
    fn worktree_sources_share_one_container_allocation_per_group() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let entry = crate::worktree_inventory::WorktreeEntry {
            id: "shared-group".into(),
            kind: crate::worktree_inventory::WorktreeEntryKind::Workspace,
            path: temp.path().join("worktree"),
            label: "shared-group".into(),
            branch: Some("work/shared-group".into()),
            is_active: false,
        };
        write_shard(&entry.path, "evt-shared-first", "work-shared-first");
        write_shard(&entry.path, "evt-shared-second", "work-shared-second");
        let sources = worktree_event_sources(&[entry], None).unwrap();
        assert_eq!(sources.len(), 2);
        let first = sources[0].container.as_ref().unwrap();
        let second = sources[1].container.as_ref().unwrap();
        assert!(Arc::ptr_eq(first, second));
        assert_eq!(first.branch.as_deref(), Some("work/shared-group"));
    }

    /// Issue #8121: a settled shard directory is served from the memo, and a
    /// shard published afterwards moves the mtime and is still found.
    #[cfg(unix)]
    #[test]
    fn settled_shard_directory_is_rescanned_only_after_its_mtime_moves() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let entries = [crate::worktree_inventory::WorktreeEntry {
            id: "memo".into(),
            kind: crate::worktree_inventory::WorktreeEntryKind::Workspace,
            path: temp.path().join("worktree"),
            label: "memo".into(),
            branch: Some("work/memo".into()),
            is_active: false,
        }];
        let shard = write_shard(&entries[0].path, "evt-memo-first", "work-memo-first");
        let bucket = shard.parent().expect("bucket");
        let settled = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        for dir in [bucket, bucket.parent().expect("events dir")] {
            std::fs::File::open(dir)
                .expect("open shard directory")
                .set_modified(settled)
                .expect("backdate shard directory");
        }
        let scan = || {
            worktree_event_sources(&entries, None)
                .unwrap()
                .into_iter()
                .map(|source| (source.events_path, source.metadata))
                .collect::<Vec<_>>()
        };

        let first = scan();
        assert_eq!(first.len(), 1);
        let stamp = ShardDirStamp::of(&std::fs::symlink_metadata(bucket).unwrap()).unwrap();
        assert!(memoized_shard_dir(bucket, stamp, None).is_some());
        assert_eq!(scan(), first);

        std::fs::write(bucket.join(format!("{}.jsonl", "f".repeat(64))), "{}\n").unwrap();
        assert_eq!(scan().len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn settled_shard_bucket_snapshots_survive_the_process_memo() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let entries = [crate::worktree_inventory::WorktreeEntry {
            id: "snapshot".into(),
            kind: crate::worktree_inventory::WorktreeEntryKind::Workspace,
            path: temp.path().join("worktree"),
            label: "snapshot".into(),
            branch: Some("work/snapshot".into()),
            is_active: false,
        }];
        let snapshots_dir = temp.path().join("shard-scans");
        let first = write_shard(&entries[0].path, "evt-memo-first", "work-first");
        let second = write_shard(&entries[0].path, "evt-memo-second", "work-second");
        let first_bucket = first.parent().unwrap();
        let second_bucket = second.parent().unwrap();
        assert_ne!(first_bucket, second_bucket);
        let settled = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        for bucket in [first_bucket, second_bucket] {
            std::fs::File::open(bucket)
                .unwrap()
                .set_modified(settled)
                .unwrap();
        }
        let scan = || {
            WORK_EVENT_SHARD_STATS.with(|stats| stats.set(0));
            let sources = worktree_event_sources(&entries, Some(&snapshots_dir))
                .unwrap()
                .into_iter()
                .map(|source| (source.events_path, source.metadata))
                .collect::<Vec<_>>();
            (sources, WORK_EVENT_SHARD_STATS.with(std::cell::Cell::get))
        };
        let clear_process_memo = || {
            let mut memo = shard_dir_memo();
            for bucket in [first_bucket, second_bucket] {
                memo.make_room(bucket, 0, usize::MAX, usize::MAX);
            }
        };

        let (sources, stat_count) = scan();
        assert_eq!(sources.len(), 2);
        assert_eq!(stat_count, 2);
        clear_process_memo();
        assert_eq!(scan(), (sources, 0));

        std::fs::remove_file(&first).unwrap();
        clear_process_memo();
        let (sources, stat_count) = scan();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].0, second);
        assert_eq!(stat_count, 0, "the unchanged sibling bucket stays cached");
    }

    /// The memo of a project with hundreds of worktrees held a descriptor of
    /// every one of their millions of files.
    #[test]
    fn the_shard_memo_lets_go_of_everything_before_it_grows_too_large() {
        let mut memo = ShardDirMemo::default();
        let shards = |count: usize| {
            (0..count)
                .map(|index| ScannedShard {
                    name: Arc::from(std::ffi::OsStr::new(&index.to_string())),
                    stat: Some((1, std::time::Duration::ZERO)),
                })
                .collect::<Vec<_>>()
        };
        let temp = tempfile::tempdir().unwrap();
        let identity = ShardDirStamp::of(&std::fs::metadata(temp.path()).unwrap())
            .unwrap()
            .identity;
        let mut insert = |dir: &str, count: usize| {
            memo.make_room(Path::new(dir), count, 3, 10);
            memo.shards += count;
            let scan = Arc::new(shards(count).into());
            memo.dirs.insert(dir.into(), (identity, scan));
            (memo.dirs.len(), memo.shards)
        };
        assert_eq!(insert("a", 4), (1, 4));
        assert_eq!(insert("a", 6), (1, 6), "a new scan replaces the old one");
        assert_eq!(insert("b", 4), (2, 10));
        assert_eq!(insert("c", 1), (1, 1), "too many shards");
        assert_eq!(insert("d", 1), (2, 2));
        assert_eq!(insert("e", 1), (3, 3));
        assert_eq!(insert("f", 1), (1, 1), "too many directories");
    }

    #[test]
    fn group_record_reuses_only_an_unchanged_sidecar() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let path = temp.path().join("snapshot.json");
        let write = |path: &Path, snapshot: &str| {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "version": SHARD_BUCKET_SNAPSHOT_VERSION, "buckets": {},
                "group": {"snapshot":snapshot,"source_count":1,"legacy":null,
                          "events_dir":null,"buckets_digest":"digest"}
            }))
            .unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let read = || {
            ShardBucketSnapshots {
                path: Some(path.clone()),
                ..Default::default()
            }
            .group_record()
            .map(|r| r.snapshot.clone())
        };
        write(&path, "first");
        GROUP_HEADER_READS.set(0);
        assert_eq!(read().as_deref(), Some("first"));
        assert_eq!(read().as_deref(), Some("first"));
        let reads = GROUP_HEADER_READS.get();
        let replacement = temp.path().join("new.json");
        write(&replacement, "another");
        std::fs::rename(replacement, &path).unwrap();
        assert_eq!(read().as_deref(), Some("another"));
        std::fs::write(&path, b"{").unwrap();
        assert!(read().is_none());
        std::fs::remove_file(&path).unwrap();
        assert!(read().is_none());
        assert_eq!(reads, 1, "the second lookup must skip the sidecar body");
    }

    #[test]
    fn a_group_record_is_read_from_the_end_of_a_sidecar() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let path = temp.path().join("snapshot.json");
        let read = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            let record = group_record_at_the_end(&std::fs::File::open(&path).unwrap())?;
            Some((record.snapshot, record.source_count))
        };
        let identity = ShardDirStamp::of(&std::fs::metadata(temp.path()).unwrap())
            .unwrap()
            .identity;
        let shards = (0..100).map(|n| (format!("{n}\",\"group\":{{}}"), 1, u128::MAX));
        let file = |version, shards| ShardBucketSnapshotFile {
            version,
            buckets: BTreeMap::from([("0a".into(), ShardBucketSnapshot { identity, shards })]),
            group: Some(GroupScanRecord {
                snapshot: "found".into(),
                source_count: 7,
                legacy: Some("fingerprint".into()),
                events_dir: Some(identity),
                buckets_digest: "digest".into(),
            }),
        };
        let written = serde_json::to_vec(&file(SHARD_BUCKET_SNAPSHOT_VERSION, shards.collect()));
        let written = written.unwrap();
        assert!(written.len() > 5000);
        assert_eq!(read(&written), Some(("found".to_owned(), 7)));
        // Nothing of the shards is looked at.
        let mut shards_broken = written.clone();
        shards_broken[40..written.len() - 1000].fill(b'!');
        assert_eq!(read(&shards_broken), Some(("found".to_owned(), 7)));

        assert_eq!(read(&written[..written.len() - 1]), None);
        assert_eq!(read(b""), None);
        let mut without = file(SHARD_BUCKET_SNAPSHOT_VERSION, Vec::new());
        without.group = None;
        assert_eq!(read(&serde_json::to_vec(&without).unwrap()), None);
        let other = file(SHARD_BUCKET_SNAPSHOT_VERSION + 1, Vec::new());
        assert_eq!(read(&serde_json::to_vec(&other).unwrap()), None);
    }

    /// Issue #8121: once a full scan records the group in the sidecar, the
    /// next ingest skips the group on directory stamps alone — no shard is
    /// stat-ed even with the process memo cleared — and a shard added to
    /// the store breaks the proof and is ingested.
    #[test]
    fn group_record_short_circuits_an_unchanged_bucketed_store() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let shard = write_shard(&repo, "evt-group-first", "work-group-first");
        let bucket = shard.parent().unwrap().to_path_buf();
        let events_dir = repo.join(EVENTS_TREE_DIR);
        let settled = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        for dir in [&events_dir, &bucket] {
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                use windows::Win32::Storage::FileSystem::{
                    FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
                };
                options
                    .access_mode(FILE_WRITE_ATTRIBUTES.0)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0);
            }
            options.open(dir).unwrap().set_modified(settled).unwrap();
        }
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");
        std::fs::create_dir_all(works.parent().unwrap()).unwrap();

        let first = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(first.projection_rebuilt, "{first:?}");
        let works_first = std::fs::read(&works).unwrap();

        let clear_process_memo = || {
            let mut memo = shard_dir_memo();
            memo.make_room(&events_dir, 0, usize::MAX, usize::MAX);
            memo.make_room(&bucket, 0, usize::MAX, usize::MAX);
        };
        clear_process_memo();
        WORK_EVENT_BUCKET_DECODES.with(|count| count.set(0));
        WORK_EVENT_SHARD_STATS.with(|stats| stats.set(0));
        let second = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!second.projection_rebuilt, "{second:?}");
        assert_eq!(WORK_EVENT_BUCKET_DECODES.with(std::cell::Cell::get), 0);
        assert_eq!(
            WORK_EVENT_SHARD_STATS.with(std::cell::Cell::get),
            0,
            "a verified group must not stat a single shard"
        );
        assert_eq!(std::fs::read(&works).unwrap(), works_first);

        write_shard(&repo, "evt-group-added", "work-group-added");
        clear_process_memo();
        let third = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(third.load_error.is_none(), "{third:?}");
        let works_third = String::from_utf8(std::fs::read(&works).unwrap()).unwrap();
        assert!(works_third.contains("work-group-added"), "{works_third}");
    }

    #[test]
    fn validated_local_payloads_share_only_identical_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let first = temp.path().join("first.jsonl");
        let second = temp.path().join("second.jsonl");
        let bytes = format!(
            "{}\n",
            event_line("same-id", "work-memory", "Original", "2026-08-12T01:00:00Z")
        );
        std::fs::write(&first, &bytes).unwrap();
        std::fs::write(&second, &bytes).unwrap();
        let mut cache = LocalSourceContents::default();
        let a = read_shared_work_event_source(&first, WorkEventsSourceKind::Legacy, &mut cache)
            .unwrap();
        let b = read_shared_work_event_source(&second, WorkEventsSourceKind::Legacy, &mut cache)
            .unwrap();
        assert!(
            Arc::ptr_eq(&a, &b),
            "identical raw history is retained once"
        );
        std::fs::write(&second, bytes.replace("Original", "Changed")).unwrap();
        let c = read_shared_work_event_source(&second, WorkEventsSourceKind::Legacy, &mut cache)
            .unwrap();
        assert!(
            !Arc::ptr_eq(&a, &c),
            "same event id with differing payload remains distinct"
        );
        assert!(
            read_shared_work_event_source(&first, WorkEventsSourceKind::Shard, &mut cache).is_err(),
            "sharing never bypasses each source's validation"
        );
    }

    #[test]
    fn identical_shard_aliases_validate_once_and_recheck_changed_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let a = write_shard(&temp.path().join("a"), "shared", "work");
        let b = write_shard(&temp.path().join("b"), "shared", "work");
        let mut cache = LocalSourceContents::default();
        let mut read = |path: &Path| {
            read_shared_work_event_source(path, WorkEventsSourceKind::Shard, &mut cache)
        };
        WORK_EVENT_SHARD_DECODES.with(|count| count.set(0));
        let first = read(&a).unwrap();
        assert!(Arc::ptr_eq(&first, &read(&b).unwrap()));
        assert_eq!(WORK_EVENT_SHARD_DECODES.with(std::cell::Cell::get), 1);
        std::fs::write(&b, first.replace("Grouped intake work", "Changed")).unwrap();
        assert_ne!(first, read(&b).unwrap());
        assert_eq!(WORK_EVENT_SHARD_DECODES.with(std::cell::Cell::get), 2);
        std::fs::write(&b, b"{}\n").unwrap();
        assert!(read(&b).is_err());
        let wrong_bucket = temp
            .path()
            .join("events/wrong")
            .join(a.file_name().unwrap());
        std::fs::create_dir_all(wrong_bucket.parent().unwrap()).unwrap();
        std::fs::copy(&a, &wrong_bucket).unwrap();
        assert!(read(&wrong_bucket).is_err());
    }

    #[test]
    fn missing_event_store_still_rejects_a_non_directory_managed_parent() {
        let root = tempfile::tempdir().expect("managed root");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        std::fs::create_dir_all(root.path().join(".gwt")).expect("create .gwt");
        std::fs::write(root.path().join(".gwt/work"), b"not a directory")
            .expect("replace managed parent with a file");

        let error = validate_work_event_store_path(&root.path().join(".gwt/work/events"))
            .expect_err("a missing leaf must not bypass managed-parent validation");

        assert!(
            error.to_string().contains("not a real directory"),
            "{error}"
        );
    }

    #[test]
    fn shared_ref_blob_validates_and_decodes_once_per_oid_and_path() {
        let event_id = "evt-shared-ref-decode";
        let event = event_line(
            event_id,
            "work-shared-ref-decode",
            "Shared decode work",
            "2026-08-13T01:00:00Z",
        );
        let bytes = format!("{event}\n").into_bytes();
        let digest = format!("{:x}", sha2::Sha256::digest(event_id.as_bytes()));
        let path = format!(".gwt/work/events/{}/{}.jsonl", &digest[..2], digest);
        let oid = "a".repeat(40);
        let mut cache = HashMap::new();
        let validations = std::sync::atomic::AtomicUsize::new(0);

        let first = shared_ref_source_content(
            &mut cache,
            &oid,
            &path,
            WorkEventsSourceKind::Shard,
            &bytes,
            |path, bytes| {
                validations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                validate_work_event_shard(path, bytes)
            },
        )
        .expect("validate first ref descriptor");
        let second = shared_ref_source_content(
            &mut cache,
            &oid,
            &path,
            WorkEventsSourceKind::Shard,
            &bytes,
            |path, bytes| {
                validations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                validate_work_event_shard(path, bytes)
            },
        )
        .expect("reuse validation for second ref descriptor");

        assert_eq!(validations.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(Arc::ptr_eq(&first, &second));

        let invalid_oid = "b".repeat(40);
        let invalid_path = ".gwt/work/events/00/invalid.jsonl";
        for _ in 0..2 {
            let error = shared_ref_source_content(
                &mut cache,
                &invalid_oid,
                invalid_path,
                WorkEventsSourceKind::Shard,
                b"invalid\n",
                |path, bytes| {
                    validations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    validate_work_event_shard(path, bytes)
                },
            )
            .expect_err("invalid shared descriptor must stay fail-closed");
            assert!(error.to_string().contains("invalid filename"), "{error}");
        }
        assert_eq!(
            validations.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "the shared invalid descriptor must also validate only once"
        );
    }
    use gwt_core::work_events_intake::WorkEventsIntakeState;
    use sha2::Digest;
    use std::process::Command;

    pub(super) fn run(cmd: &mut Command) {
        let output = cmd.output().expect("git command should run");
        assert!(
            output.status.success(),
            "git command failed: {}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    pub(super) fn init_repo(path: &Path) {
        run(gwt_core::process::hidden_command("git")
            .args(["init", "--initial-branch=main"])
            .current_dir(path));
        run(gwt_core::process::hidden_command("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(path));
        run(gwt_core::process::hidden_command("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(path));
        // A commit may start `git maintenance` in the background, and that
        // removes the entry of a worktree which is just being added.
        run(gwt_core::process::hidden_command("git")
            .args(["config", "maintenance.auto", "false"])
            .current_dir(path));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(path));
    }

    pub(super) fn event_line(id: &str, work_id: &str, title: &str, updated_at: &str) -> String {
        format!(
            "{{\"id\":\"{id}\",\"work_item_id\":\"{work_id}\",\"kind\":\"start\",\"updated_at\":\"{updated_at}\",\"title\":\"{title}\",\"status_category\":\"active\"}}"
        )
    }

    struct SessionEventFixture<'a> {
        id: &'a str,
        work_id: &'a str,
        kind: &'a str,
        title: &'a str,
        session_id: &'a str,
        branch: &'a str,
        worktree_path: &'a Path,
        updated_at: &'a str,
    }

    fn session_event_line(event: SessionEventFixture<'_>) -> String {
        serde_json::json!({
            "id": event.id,
            "work_item_id": event.work_id,
            "kind": event.kind,
            "updated_at": event.updated_at,
            "title": event.title,
            "status_category": "active",
            "agent_session_id": event.session_id,
            "execution_container": {
                "branch": event.branch,
                "worktree_path": event.worktree_path,
            },
        })
        .to_string()
    }

    /// Issue #4378 AC-1: startup already listed the worktrees, so the ingest
    /// reads its worktree sources from that inventory instead of running
    /// `git worktree list` again. The worktree below is a plain directory that
    /// only the inventory names, so a listing of its own would never find it.
    #[test]
    fn ingest_reads_worktree_sources_from_the_startup_inventory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let worktree = temp.path().join("inventory-only");
        std::fs::create_dir_all(worktree.join(".gwt/work")).expect("mk .gwt/work");
        std::fs::write(
            worktree.join(".gwt/work/events.jsonl"),
            format!(
                "{}\n",
                event_line(
                    "evt-inventory-1",
                    "work-inventory-cccc3333",
                    "inventory work",
                    "2026-06-03T10:00:00Z"
                )
            ),
        )
        .expect("write inventory worktree events");
        let inventory = vec![crate::worktree_inventory::WorktreeEntry {
            id: "inventory-only".to_string(),
            kind: crate::worktree_inventory::WorktreeEntryKind::Workspace,
            path: worktree.clone(),
            label: "work/inventory-only".to_string(),
            branch: Some("work/inventory-only".to_string()),
            is_active: false,
        }];
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");

        let summary = ingest_project_work_events_paths_with_inventory(
            &repo,
            &work_items_path,
            &state_path,
            Some(&inventory),
        );

        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("projection");
        assert!(
            projection
                .work_items
                .iter()
                .any(|item| item.id == "work-inventory-cccc3333"),
            "the inventory worktree's events must be ingested: {summary:?}"
        );
    }

    /// SC-258: events committed on another branch (visible only as a fetched
    /// origin ref) restore the Work skeleton without any checkout; the local
    /// working copy of the repo is also swept. Second run is fingerprint-
    /// skipped end to end.
    #[test]
    fn ingest_restores_skeleton_from_worktree_fs_and_origin_ref() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);

        // Worktree fs source: uncommitted events.jsonl in the main checkout.
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("mk .gwt/work");
        std::fs::write(
            repo.join(".gwt/work/events.jsonl"),
            format!(
                "{}\n",
                event_line(
                    "evt-fs-1",
                    "work-fs-aaaa1111",
                    "fs work",
                    "2026-06-01T10:00:00Z"
                )
            ),
        )
        .expect("write fs events");

        // Origin ref source: events.jsonl committed on a side branch that is
        // NOT checked out anywhere, forged as a remote tracking ref.
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/remote-side"])
            .current_dir(&repo));
        std::fs::write(
            repo.join(".gwt/work/events.jsonl"),
            format!(
                "{}\n",
                event_line(
                    "evt-ref-1",
                    "work-ref-bbbb2222",
                    "remote work",
                    "2026-06-02T10:00:00Z"
                )
            ),
        )
        .expect("write ref events");
        run(gwt_core::process::hidden_command("git")
            .args(["add", ".gwt/work/events.jsonl"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "remote events"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["update-ref", "refs/remotes/origin/work/remote-side", "HEAD"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(&repo));
        // Restore the fs source clobbered by the branch dance.
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("mk .gwt/work");
        std::fs::write(
            repo.join(".gwt/work/events.jsonl"),
            format!(
                "{}\n",
                event_line(
                    "evt-fs-1",
                    "work-fs-aaaa1111",
                    "fs work",
                    "2026-06-01T10:00:00Z"
                )
            ),
        )
        .expect("rewrite fs events");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");

        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(
            first.events_applied >= 2,
            "fs + ref events applied: {first:?}"
        );

        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("projection");
        let ids: Vec<&str> = projection
            .work_items
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert!(ids.contains(&"work-fs-aaaa1111"), "fs skeleton restored");
        assert!(
            ids.contains(&"work-ref-bbbb2222"),
            "origin ref skeleton restored"
        );
        let remote_item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-ref-bbbb2222")
            .expect("remote item");
        assert!(
            remote_item.execution_containers.is_empty(),
            "restoring legacy history must not grant ownership of its reader source"
        );

        // Second run: every source fingerprint is current — nothing re-reads.
        let second = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(second.events_applied, 0);
        assert_eq!(second.sources_ingested, 0);
        assert!(second.sources_skipped >= 2, "fingerprint skip: {second:?}");
    }

    #[test]
    fn ingest_dual_reads_local_legacy_and_canonical_shards_exactly_once() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);

        let legacy_event = event_line(
            "evt-dual-legacy",
            "work-dual-legacy",
            "Legacy work",
            "2026-08-12T01:00:00Z",
        );
        let shard_event = event_line(
            "evt-dual-shard",
            "work-dual-shard",
            "Shard work",
            "2026-08-12T02:00:00Z",
        );
        let work_dir = repo.join(".gwt/work");
        std::fs::create_dir_all(work_dir.join("events")).expect("event store");
        std::fs::write(work_dir.join("events.jsonl"), format!("{legacy_event}\n"))
            .expect("legacy source");
        let shard_id = format!("{:x}", sha2::Sha256::digest(b"evt-dual-shard"));
        std::fs::write(
            work_dir.join("events").join(format!("{shard_id}.jsonl")),
            format!("{shard_event}\n"),
        )
        .expect("shard source");
        let duplicate_id = format!("{:x}", sha2::Sha256::digest(b"evt-dual-legacy"));
        std::fs::write(
            work_dir
                .join("events")
                .join(format!("{duplicate_id}.jsonl")),
            format!("{legacy_event}\n"),
        )
        .expect("duplicate shard source");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            summary.projection_rebuilt,
            "initial dual-read rebuild: {summary:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("projection");
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-dual-legacy"));
        let shard = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-dual-shard")
            .expect("shard Work restored");
        assert_eq!(shard.events.len(), 1, "one shard event is folded once");
        let legacy = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-dual-legacy")
            .expect("legacy Work restored");
        assert_eq!(
            legacy.events.len(),
            1,
            "legacy/shard duplicate is exact-once"
        );
    }

    #[test]
    fn unchanged_pass_does_not_read_immutable_local_shard_bytes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let event_id = "evt-local-immutable-cache";
        let event = event_line(
            event_id,
            "work-local-immutable-cache",
            "Immutable cache work",
            "2026-08-12T02:30:00Z",
        );
        let digest = format!("{:x}", sha2::Sha256::digest(event_id.as_bytes()));
        let shard = repo
            .join(EVENTS_TREE_DIR)
            .join(&digest[..2])
            .join(format!("{digest}.jsonl"));
        std::fs::create_dir_all(shard.parent().expect("bucket")).expect("event bucket");
        std::fs::write(&shard, format!("{event}\n")).expect("event shard");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(first.projection_rebuilt, "{first:?}");

        let reads = std::sync::atomic::AtomicUsize::new(0);
        let second = ingest_project_work_events_paths_with_source_read_hook(
            &repo,
            &work_items_path,
            &state_path,
            |_| {
                reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            },
        );

        assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(second.events_applied, 0);
        assert_eq!(second.sources_ingested, 0);
        assert!(second.sources_skipped >= 1, "{second:?}");
    }

    fn write_legacy_log(repo: &Path, events: &[(&str, &str)]) {
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().expect("work dir")).expect("work dir");
        let content = events
            .iter()
            .map(|(event_id, work_id)| {
                event_line(event_id, work_id, "Legacy work", "2026-08-12T02:30:00Z") + "\n"
            })
            .collect::<String>();
        std::fs::write(legacy, content).expect("legacy log");
    }

    /// Issue #4371: every trigger read all 239 frozen legacy logs (398.5 MB)
    /// in full only to hash them. Like a shard, an unchanged legacy log is
    /// judged by its metadata, and the rebuild records that same fingerprint.
    #[test]
    fn unchanged_pass_does_not_read_legacy_log_bytes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        write_legacy_log(&repo, &[("evt-legacy-cache", "work-legacy-cache")]);
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(first.projection_rebuilt, "{first:?}");

        let reads = std::sync::atomic::AtomicUsize::new(0);
        let second = ingest_project_work_events_paths_with_source_read_hook(
            &repo,
            &work_items_path,
            &state_path,
            |_| {
                reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            },
        );

        assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(!second.projection_rebuilt, "{second:?}");
        assert_eq!(second.sources_ingested, 0);
    }

    /// Issue #4371: judging legacy logs by metadata must not hide a change.
    #[test]
    fn changed_legacy_log_is_read_on_the_next_pass() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        write_legacy_log(&repo, &[("evt-legacy-first", "work-legacy-first")]);
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        write_legacy_log(
            &repo,
            &[
                ("evt-legacy-first", "work-legacy-first"),
                ("evt-legacy-second", "work-legacy-second"),
            ],
        );
        ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("projection");
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-legacy-second"));
    }

    #[test]
    fn ingest_restores_shard_committed_only_on_fetched_origin_ref() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/remote-shard"])
            .current_dir(&repo));
        let event = event_line(
            "evt-remote-shard",
            "work-remote-shard",
            "Remote shard work",
            "2026-08-12T03:00:00Z",
        );
        let hash = format!("{:x}", sha2::Sha256::digest(b"evt-remote-shard"));
        let shard = repo.join(EVENTS_TREE_DIR).join(format!("{hash}.jsonl"));
        std::fs::create_dir_all(shard.parent().unwrap()).expect("event store");
        std::fs::write(&shard, format!("{event}\n")).expect("remote shard");
        run(gwt_core::process::hidden_command("git")
            .args(["add", ".gwt/work/events"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "remote shard"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/work/remote-shard",
                "HEAD",
            ])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(&repo));
        assert!(!repo.join(EVENTS_TREE_DIR).exists(), "shard is ref-only");
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("complete local source discovery");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(summary.projection_rebuilt, "ref shard rebuild: {summary:?}");
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-remote-shard")
            .expect("ref shard Work restored");
        assert!(
            item.execution_containers.is_empty(),
            "a fetched shard without an explicit container restores history only"
        );
    }

    #[test]
    fn invalid_shard_defers_rebuild_and_preserves_existing_projection() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-preserved",
                    "work-preserved",
                    "Preserved work",
                    "2026-08-12T04:00:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let before = std::fs::read(&work_items_path).expect("projection before invalid shard");

        let invalid = repo.join(EVENTS_TREE_DIR).join("not-a-sha256.jsonl");
        std::fs::create_dir_all(invalid.parent().unwrap()).expect("event store");
        std::fs::write(&invalid, b"{}\n").expect("invalid shard");
        let mut stale = load_work_events_intake_state(&state_path);
        stale.record_projection_version("source-context-v6-complete-project-transaction");
        save_work_events_intake_state(&state_path, &stale).expect("force rebuild");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            !summary.projection_rebuilt,
            "invalid shard must defer: {summary:?}"
        );
        assert_eq!(std::fs::read(&work_items_path).unwrap(), before);
        assert!(!load_work_events_intake_state(&state_path)
            .projection_is_current(SOURCE_CONTEXT_FINGERPRINT_VERSION));
    }

    #[cfg(unix)]
    fn assert_symlinked_local_managed_event_parent_defers(managed_parent: &str) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-symlink-parent-base",
                    "work-symlink-parent-base",
                    "Symlink parent base",
                    "2026-08-12T04:05:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let projection_before = std::fs::read(&work_items_path).expect("projection before");
        let state_before = intake_state_files(&state_path);

        let external_parent = temp
            .path()
            .join(format!("external-{}", managed_parent.replace('/', "-")));
        std::fs::create_dir_all(&external_parent).expect("external managed parent");
        let link = repo.join(managed_parent);
        std::fs::remove_dir_all(&link).expect("replace managed parent");
        std::os::unix::fs::symlink(&external_parent, &link).expect("symlink managed parent");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(!summary.projection_rebuilt, "must defer: {summary:?}");
        assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
        assert_eq!(intake_state_files(&state_path), state_before);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_local_gwt_parent_defers_rebuild_without_mutation() {
        assert_symlinked_local_managed_event_parent_defers(".gwt");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_local_work_parent_defers_rebuild_without_mutation() {
        assert_symlinked_local_managed_event_parent_defers(".gwt/work");
    }

    fn assert_missing_local_managed_event_parent_is_authoritative_deletion(managed_parent: &str) {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-missing-parent-base",
                    "work-missing-parent-base",
                    "Missing parent base",
                    "2026-08-12T04:07:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let missing = repo.join(managed_parent);
        std::fs::remove_dir_all(&missing).expect("remove managed parent");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            summary.projection_rebuilt,
            "a previously tracked source disappearing is an authoritative deletion: {summary:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("empty projection");
        assert!(projection.work_items.is_empty());
    }

    #[test]
    fn missing_local_gwt_parent_removes_previously_tracked_source() {
        assert_missing_local_managed_event_parent_is_authoritative_deletion(".gwt");
    }

    #[test]
    fn missing_local_work_parent_removes_previously_tracked_source() {
        assert_missing_local_managed_event_parent_is_authoritative_deletion(".gwt/work");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_local_event_store_defers_rebuild_without_mutating_projection_or_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-symlink-root-base",
                    "work-symlink-root-base",
                    "Symlink root base",
                    "2026-08-12T04:10:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let projection_before = std::fs::read(&work_items_path).expect("projection before");
        let state_before = intake_state_files(&state_path);

        let external = temp.path().join("external-events");
        std::fs::create_dir_all(&external).expect("external event store");
        let id = "evt-outside-symlink-root";
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        std::fs::write(
            external.join(format!("{hash}.jsonl")),
            format!(
                "{}\n",
                event_line(
                    id,
                    "work-outside-symlink-root",
                    "Must stay outside",
                    "2026-08-12T04:11:00Z",
                )
            ),
        )
        .expect("external shard");
        std::os::unix::fs::symlink(&external, repo.join(EVENTS_TREE_DIR))
            .expect("symlink event store");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(!summary.projection_rebuilt, "must defer: {summary:?}");
        assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
        assert_eq!(intake_state_files(&state_path), state_before);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_local_event_shard_defers_rebuild_without_mutating_projection_or_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-symlink-entry-base",
                    "work-symlink-entry-base",
                    "Symlink entry base",
                    "2026-08-12T04:20:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let projection_before = std::fs::read(&work_items_path).expect("projection before");
        let state_before = intake_state_files(&state_path);

        let id = "evt-outside-symlink-entry";
        let target = temp.path().join("outside-event.jsonl");
        std::fs::write(
            &target,
            format!(
                "{}\n",
                event_line(
                    id,
                    "work-outside-symlink-entry",
                    "Must stay outside",
                    "2026-08-12T04:21:00Z",
                )
            ),
        )
        .expect("external shard");
        let events_dir = repo.join(EVENTS_TREE_DIR);
        std::fs::create_dir_all(&events_dir).expect("real event store");
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        std::os::unix::fs::symlink(&target, events_dir.join(format!("{hash}.jsonl")))
            .expect("symlink shard");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(!summary.projection_rebuilt, "must defer: {summary:?}");
        assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
        assert_eq!(intake_state_files(&state_path), state_before);
    }

    #[test]
    fn nested_ref_shard_defers_rebuild_without_mutating_projection_or_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-nested-ref-base",
                    "work-nested-ref-base",
                    "Nested ref base",
                    "2026-08-12T04:30:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let projection_before = std::fs::read(&work_items_path).expect("projection before");
        let state_before = intake_state_files(&state_path);

        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/nested-ref-shard"])
            .current_dir(&repo));
        let id = "evt-nested-ref-shard";
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        let nested = repo
            .join(EVENTS_TREE_DIR)
            .join("nested")
            .join(format!("{hash}.jsonl"));
        std::fs::create_dir_all(nested.parent().unwrap()).expect("nested event store");
        std::fs::write(
            &nested,
            format!(
                "{}\n",
                event_line(
                    id,
                    "work-nested-ref-shard",
                    "Nested ref shard",
                    "2026-08-12T04:31:00Z",
                )
            ),
        )
        .expect("nested ref shard");
        run(gwt_core::process::hidden_command("git")
            .args(["add", ".gwt/work/events"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "nested ref shard"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/work/nested-ref-shard",
                "HEAD",
            ])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(&repo));

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(!summary.projection_rebuilt, "must defer: {summary:?}");
        assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
        assert_eq!(intake_state_files(&state_path), state_before);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_mode_ref_shard_defers_rebuild_without_mutating_projection_or_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-symlink-ref-base",
                    "work-symlink-ref-base",
                    "Symlink ref base",
                    "2026-08-12T04:40:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let projection_before = std::fs::read(&work_items_path).expect("projection before");
        let state_before = intake_state_files(&state_path);

        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/symlink-ref-shard"])
            .current_dir(&repo));
        let id = "evt-symlink-ref-shard";
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        let shard = repo.join(EVENTS_TREE_DIR).join(format!("{hash}.jsonl"));
        std::fs::create_dir_all(shard.parent().unwrap()).expect("event store");
        let event = event_line(
            id,
            "work-symlink-ref-shard",
            "Symlink ref shard",
            "2026-08-12T04:41:00Z",
        );
        std::os::unix::fs::symlink(format!("{event}\n"), &shard)
            .expect("event-shaped symlink target");
        run(gwt_core::process::hidden_command("git")
            .args(["add", ".gwt/work/events"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "symlink ref shard"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/work/symlink-ref-shard",
                "HEAD",
            ])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(&repo));

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(!summary.projection_rebuilt, "must defer: {summary:?}");
        assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
        assert_eq!(intake_state_files(&state_path), state_before);
    }

    #[test]
    fn incomplete_event_schema_shard_defers_rebuild_and_preserves_projection() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-schema-preserved",
                    "work-schema-preserved",
                    "Schema preserved work",
                    "2026-08-12T04:30:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );
        let before = std::fs::read(&work_items_path).expect("projection before invalid schema");

        let id = "evt-id-only";
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        let invalid = repo.join(EVENTS_TREE_DIR).join(format!("{hash}.jsonl"));
        std::fs::create_dir_all(invalid.parent().unwrap()).expect("event store");
        std::fs::write(&invalid, format!("{{\"id\":\"{id}\"}}\n")).expect("incomplete event shard");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            !summary.projection_rebuilt,
            "incomplete schema shard must defer: {summary:?}"
        );
        assert_eq!(std::fs::read(&work_items_path).unwrap(), before);
    }

    #[test]
    fn future_opaque_event_shard_is_source_valid_and_skipped() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-known-before-future",
                    "work-known-before-future",
                    "Known work",
                    "2026-08-12T04:45:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );

        let id = "evt-future-opaque";
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        let shard = repo.join(EVENTS_TREE_DIR).join(format!("{hash}.jsonl"));
        std::fs::create_dir_all(shard.parent().unwrap()).expect("event store");
        let future = serde_json::json!({
            "id": id,
            "work_item_id": "work-future-opaque",
            "kind": "future_release_kind",
            "updated_at": "2026-08-12T05:00:00Z",
            "future_top_level": { "preserve": [1, 2, 3] },
        });
        let future_bytes = format!("{future}\n").into_bytes();
        std::fs::write(&shard, &future_bytes).expect("future event shard");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            !summary.projection_rebuilt,
            "immutable addition is incremental"
        );
        assert_eq!(summary.sources_ingested, 1);
        assert_eq!(summary.events_applied, 0, "future event remains opaque");
        assert_eq!(std::fs::read(&shard).unwrap(), future_bytes);
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-known-before-future"));
        assert!(!projection
            .work_items
            .iter()
            .any(|item| item.id == "work-future-opaque"));
    }

    /// Issue #8121 fixture: a repo whose store holds `ids` as folded shards.
    fn repo_with_folded_shards(
        temp: &Path,
        ids: &[&str],
    ) -> (PathBuf, PathBuf, PathBuf, Vec<PathBuf>) {
        let repo = temp.join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let shards = ids
            .iter()
            .map(|id| write_shard(&repo, id, &format!("work-{id}")))
            .collect::<Vec<_>>();
        let works = temp.join("state/works.json");
        let state = temp.join("state/work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        (repo, works, state, shards)
    }

    /// What an execution recovery does to an untracked shard: record the
    /// removal in the retired-source list, then remove the file.
    fn retire_shard(repo: &Path, state: &Path, shard: &Path, remove: bool) {
        let worktree = dunce::canonicalize(repo).expect("canonical worktree");
        let relative = dunce::canonicalize(shard)
            .expect("canonical shard")
            .strip_prefix(&worktree)
            .expect("shard below worktree")
            .to_string_lossy()
            .into_owned();
        gwt_core::work_events_intake::retire_worktree_source(
            state,
            &gwt_core::work_events_intake::RetiredWorktreeSource::new(&worktree, &relative),
        )
        .expect("retired source row");
        if remove {
            std::fs::remove_file(shard).expect("remove retired shard");
        }
    }

    fn retired_rows(state: &Path) -> usize {
        gwt_core::work_events_intake::read_retired_worktree_sources(state).len()
    }

    /// Issue #8121 (owner decision 2026-12-09, option A): a shard the recovery
    /// retired is dropped from the intake cache by the next pass, on the
    /// recovery's own record. The pass stays incremental and the projection
    /// keeps what it had folded.
    #[test]
    fn shard_retired_by_recovery_drops_its_fingerprint_without_a_rebuild() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, works, state, shards) =
            repo_with_folded_shards(temp.path(), &["evt-kept", "evt-retired"]);
        let folded = folded_work_items(&works);
        let held = WorkEventsIntakeStore::open(&state).source_count();

        retire_shard(&repo, &state, &shards[1], true);
        let summary = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(
            !summary.projection_rebuilt,
            "must stay incremental: {summary:?}"
        );
        assert!(summary.rebuild_trigger.is_none(), "{summary:?}");
        assert_eq!(WorkEventsIntakeStore::open(&state).source_count(), held - 1);
        assert_eq!(retired_rows(&state), 0, "a settled row leaves the list");
        assert_eq!(folded_work_items(&works), folded, "folded history is kept");

        let again = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!again.projection_rebuilt, "{again:?}");
        assert_eq!(again.sources_ingested, 0, "{again:?}");
    }

    /// Issue #5767: a worktree gwt removed itself is dropped from the intake
    /// cache on the removal's record, without the full rebuild an unrecorded
    /// disappearance costs, and the folded history stays.
    #[test]
    fn removed_worktree_rebuilds_only_without_its_record() {
        for recorded in [true, false] {
            let temp = tempfile::tempdir().expect("tempdir");
            let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&repo).expect("repo dir");
            init_repo(&repo);
            write_shard(&repo, "evt-main", "work-main");
            let worktree = temp.path().join("work-issue-1");
            let manager = gwt_git::WorktreeManager::new(&repo);
            manager
                .create_from_base("HEAD", "work/issue-1", &worktree)
                .expect("worktree");
            write_shard(&worktree, "evt-issue", "work-issue");
            let works = temp.path().join("state/works.json");
            let state = temp.path().join("state/work-events-intake.json");
            assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
            let folded = folded_work_items(&works);

            let canonical = dunce::canonicalize(&worktree).expect("canonical worktree");
            if recorded {
                gwt_core::work_events_intake::retire_worktree_source(
                    &state,
                    &gwt_core::work_events_intake::RetiredWorktreeSource::whole_worktree(
                        &canonical,
                    ),
                )
                .expect("removal row");
                let before = ingest_project_work_events_paths(&repo, &works, &state);
                assert!(!before.projection_rebuilt, "{before:?}");
                assert_eq!(retired_rows(&state), 1, "the worktree is still there");
            }
            manager.remove_force(&worktree).expect("remove worktree");
            let summary = ingest_project_work_events_paths(&repo, &works, &state);

            assert_eq!(summary.projection_rebuilt, !recorded, "{summary:?}");
            if recorded {
                assert!(summary.rebuild_trigger.is_none(), "{summary:?}");
                assert_eq!(folded_work_items(&works), folded, "folded history is kept");
                assert_eq!(retired_rows(&state), 0, "a settled row leaves the list");
                let again = ingest_project_work_events_paths(&repo, &works, &state);
                assert!(!again.projection_rebuilt, "{again:?}");
            } else {
                assert_eq!(
                    summary.rebuild_trigger.expect("trigger").cause,
                    WorkEventsRebuildCause::WorktreeVanished
                );
            }
        }
    }

    /// Issue #8121: the recovery can retire a shard while a pass that already
    /// compared its group is still running. That pass saves the fingerprint;
    /// the row survives it, so the following pass drops the fingerprint.
    #[test]
    fn shard_retired_while_a_pass_runs_keeps_the_following_pass_incremental() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, works, state, shards) =
            repo_with_folded_shards(temp.path(), &["evt-kept", "evt-retired-mid-pass"]);
        write_shard(&repo, "evt-added", "work-evt-added");

        let running = {
            let (repo, state, shard) = (repo.clone(), state.clone(), shards[1].clone());
            ingest_project_work_events_paths_with_before_intake(
                &repo.clone(),
                &works,
                &state.clone(),
                move || retire_shard(&repo, &state, &shard, true),
            )
        };
        assert!(!running.projection_rebuilt, "{running:?}");
        assert_eq!(
            retired_rows(&state),
            1,
            "the running pass must not settle it"
        );

        let following = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(!following.projection_rebuilt, "{following:?}");
        assert!(following.rebuild_trigger.is_none(), "{following:?}");
        assert_eq!(retired_rows(&state), 0);
    }

    /// Issue #8121: only the recovery's record spares the rebuild. A source
    /// that disappears next to a retired one still rebuilds.
    #[test]
    fn shard_missing_without_a_retired_row_still_rebuilds() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, works, state, shards) =
            repo_with_folded_shards(temp.path(), &["evt-kept", "evt-retired", "evt-lost"]);

        retire_shard(&repo, &state, &shards[1], true);
        std::fs::remove_file(&shards[2]).expect("unrecorded deletion");
        let summary = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(summary.projection_rebuilt, "{summary:?}");
        let trigger = summary.rebuild_trigger.as_ref().expect("recorded trigger");
        assert_eq!(trigger.cause, WorkEventsRebuildCause::WorktreeSourceChanged);
    }

    /// Issue #8121: the recovery records the row before it removes the file.
    /// When it stopped in between, the file is still a source: nothing is
    /// dropped and the row waits for the removal.
    #[test]
    fn retired_row_whose_shard_is_still_present_drops_nothing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, works, state, shards) =
            repo_with_folded_shards(temp.path(), &["evt-kept", "evt-listed-only"]);
        let held = WorkEventsIntakeStore::open(&state).source_count();

        retire_shard(&repo, &state, &shards[1], false);
        write_shard(&repo, "evt-added", "work-evt-added");
        let summary = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(!summary.projection_rebuilt, "{summary:?}");
        assert_eq!(WorkEventsIntakeStore::open(&state).source_count(), held + 1);
        assert_eq!(retired_rows(&state), 1, "the row waits for the removal");

        std::fs::remove_file(&shards[1]).expect("the recovery finishes later");
        let later = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!later.projection_rebuilt, "{later:?}");
        assert_eq!(WorkEventsIntakeStore::open(&state).source_count(), held);
        assert_eq!(retired_rows(&state), 0);
    }

    #[test]
    fn shard_source_list_fingerprint_rebuilds_after_deletion() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let events_dir = repo.join(EVENTS_TREE_DIR);
        std::fs::create_dir_all(&events_dir).expect("event store");
        let mut shards = Vec::new();
        for (id, work_id, hour) in [
            ("evt-kept-shard", "work-kept-shard", 5),
            ("evt-deleted-shard", "work-deleted-shard", 6),
        ] {
            let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
            let path = events_dir.join(format!("{hash}.jsonl"));
            std::fs::write(
                &path,
                format!(
                    "{}\n",
                    event_line(
                        id,
                        work_id,
                        work_id,
                        &format!("2026-08-12T{hour:02}:00:00Z"),
                    )
                ),
            )
            .expect("shard");
            shards.push(path);
        }
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );

        std::fs::remove_file(&shards[1]).expect("delete shard");
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            summary.projection_rebuilt,
            "deletion changes source snapshot: {summary:?}"
        );
        let trigger = summary.rebuild_trigger.as_ref().expect("recorded trigger");
        assert_eq!(trigger.cause, WorkEventsRebuildCause::WorktreeSourceChanged);
        assert!(
            trigger
                .group
                .as_deref()
                .is_some_and(|group| group.starts_with(SOURCE_WORKTREE)),
            "the changed worktree group is named: {trigger:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-kept-shard"));
        assert!(!projection
            .work_items
            .iter()
            .any(|item| item.id == "work-deleted-shard"));
    }

    #[test]
    fn tracked_source_list_rebuilds_after_local_legacy_source_deletion() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-local-legacy-delete",
                    "work-local-legacy-delete",
                    "Deleted local legacy",
                    "2026-08-12T06:30:00Z",
                )
            ),
        )
        .expect("legacy source");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );

        std::fs::remove_file(&legacy).expect("delete local legacy source");
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            summary.projection_rebuilt,
            "complete discovery of an empty source list is authoritative: {summary:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        assert!(!projection
            .work_items
            .iter()
            .any(|item| item.id == "work-local-legacy-delete"));
    }

    #[test]
    fn tracked_source_list_rebuilds_after_origin_legacy_ref_deletion() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/deleted-origin-legacy"])
            .current_dir(&repo));
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-origin-legacy-delete",
                    "work-origin-legacy-delete",
                    "Deleted origin legacy",
                    "2026-08-12T06:45:00Z",
                )
            ),
        )
        .expect("legacy source");
        run(gwt_core::process::hidden_command("git")
            .args(["add", EVENTS_TREE_PATH])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "origin legacy"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/work/deleted-origin-legacy",
                "HEAD",
            ])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(&repo));
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("complete local source discovery");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );

        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "-d",
                "refs/remotes/origin/work/deleted-origin-legacy",
            ])
            .current_dir(&repo));
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            summary.projection_rebuilt,
            "ref deletion changes source list: {summary:?}"
        );
        let trigger = summary.rebuild_trigger.as_ref().expect("recorded trigger");
        assert_eq!(trigger.cause, WorkEventsRebuildCause::RefVanished);
        assert!(
            trigger.group.as_deref().is_some_and(|group| {
                group.starts_with(SOURCE_REF) && group.contains("work/deleted-origin-legacy")
            }),
            "the vanished ref group is named: {trigger:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        assert!(!projection
            .work_items
            .iter()
            .any(|item| item.id == "work-origin-legacy-delete"));
    }

    /// Commit one legacy event source and point `refs` at that commit.
    fn repo_with_origin_refs_sharing_one_source(repo: &Path, refs: &[&str]) {
        std::fs::create_dir_all(repo).expect("repo dir");
        init_repo(repo);
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/shared-origin-legacy"])
            .current_dir(repo));
        let legacy = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy,
            format!(
                "{}\n",
                event_line(
                    "evt-origin-shared",
                    "work-origin-shared",
                    "Shared origin legacy",
                    "2026-08-12T06:45:00Z",
                )
            ),
        )
        .expect("legacy source");
        run(gwt_core::process::hidden_command("git")
            .args(["add", EVENTS_TREE_PATH])
            .current_dir(repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "origin legacy"])
            .current_dir(repo));
        for name in refs {
            run(gwt_core::process::hidden_command("git")
                .args(["update-ref", &format!("refs/remotes/origin/{name}"), "HEAD"])
                .current_dir(repo));
        }
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(repo));
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("complete local source discovery");
    }

    pub(super) fn folded_work_items(work_items_path: &Path) -> serde_json::Value {
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(work_items_path)
                .unwrap()
                .unwrap();
        serde_json::to_value(&projection.work_items).expect("work items json")
    }

    /// Issue #8121: a merged branch's ref disappears on almost every fetch. Its
    /// sources are still held by the refs that merged it, and copies beyond the
    /// second never change the fold, so the pass must stay incremental.
    #[test]
    fn vanished_ref_whose_sources_survive_in_two_refs_keeps_the_pass_incremental() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        repo_with_origin_refs_sharing_one_source(
            &repo,
            &["work/merged-and-deleted", "develop", "work/merged-it"],
        );
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );

        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "-d",
                "refs/remotes/origin/work/merged-and-deleted",
            ])
            .current_dir(&repo));
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            !summary.projection_rebuilt && summary.rebuild_trigger.is_none(),
            "two surviving copies make the vanished ref redundant: {summary:?}"
        );
        let fresh_items = temp.path().join("fresh/works.json");
        let fresh_state = temp.path().join("fresh/work-events-intake.json");
        ingest_project_work_events_paths(&repo, &fresh_items, &fresh_state);
        assert_eq!(
            folded_work_items(&work_items_path),
            folded_work_items(&fresh_items),
            "the incremental state equals a derivation that never saw the ref"
        );
        let next = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(
            !next.projection_rebuilt,
            "the vanished group left the store: {next:?}"
        );
    }

    /// Issue #8121: a landed PR deletes its branch while `develop` advances to
    /// the same history in the same fetch. The branch's newest events then
    /// survive in `develop` alone, and the pass must still stay incremental
    /// (R26 gate: `origin/work/issue-3032`, landed four minutes before launch,
    /// forced an 84 s full rebuild).
    #[test]
    fn landed_branch_vanishing_as_develop_advances_keeps_the_pass_incremental() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        repo_with_origin_refs_sharing_one_source(&repo, &["develop", "work/other"]);
        // The landing branch: the shared history plus one event of its own.
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "work/shared-origin-legacy"])
            .current_dir(&repo));
        let hash = format!("{:x}", sha2::Sha256::digest(b"evt-landing-branch"));
        let shard = repo
            .join(EVENTS_TREE_DIR)
            .join(&hash[..2])
            .join(format!("{hash}.jsonl"));
        std::fs::create_dir_all(shard.parent().unwrap()).expect("bucket dir");
        std::fs::write(
            &shard,
            format!(
                "{}\n",
                event_line(
                    "evt-landing-branch",
                    "work-landing-branch",
                    "Landing branch",
                    "2026-08-12T07:00:00Z",
                )
            ),
        )
        .expect("landing shard");
        run(gwt_core::process::hidden_command("git")
            .args(["add", EVENTS_TREE_DIR])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "landing branch event"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["update-ref", "refs/remotes/origin/work/landing", "HEAD"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(&repo));
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        assert!(
            ingest_project_work_events_paths(&repo, &work_items_path, &state_path)
                .projection_rebuilt
        );

        // One fetch: develop fast-forwards to the landed history, the branch is gone.
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/develop",
                "refs/remotes/origin/work/landing",
            ])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["update-ref", "-d", "refs/remotes/origin/work/landing"])
            .current_dir(&repo));
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(
            !summary.projection_rebuilt && summary.rebuild_trigger.is_none(),
            "a landed branch must not force a full rebuild: {summary:?}"
        );
        let held = folded_work_items(&work_items_path);
        assert!(
            held.as_array()
                .is_some_and(|items| items.iter().any(|item| item["id"] == "work-landing-branch")),
            "the landed branch's Work stays folded: {held}"
        );
        let again = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(
            !again.projection_rebuilt && again.rebuild_trigger.is_none(),
            "the retained group does not rebuild later passes either: {again:?}"
        );

        // A second ref merges develop: every source is held twice, so the
        // retained group leaves the ledger and the state equals a derivation
        // that never saw the branch.
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/work/other",
                "refs/remotes/origin/develop",
            ])
            .current_dir(&repo));
        let merged = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!merged.projection_rebuilt, "{merged:?}");
        let settled = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!settled.projection_rebuilt, "{settled:?}");
        assert!(
            WorkEventsIntakeStore::open(&state_path)
                .group("ref:refs/remotes/origin/work/landing")
                .is_none(),
            "two surviving copies release the retained group"
        );
        let fresh_items = temp.path().join("fresh/works.json");
        let fresh_state = temp.path().join("fresh/work-events-intake.json");
        ingest_project_work_events_paths(&repo, &fresh_items, &fresh_state);
        assert_eq!(
            folded_work_items(&work_items_path),
            folded_work_items(&fresh_items),
            "the settled state equals a derivation that never saw the branch"
        );
    }

    /// One surviving copy is not proof that dropping the group leaves the fold
    /// unchanged (the fold counts the second copy), and it is not a reason to
    /// derive everything again either: the group stays in the ledger, folded,
    /// until a second copy appears.
    #[test]
    fn vanished_ref_with_a_single_surviving_copy_is_retained_without_a_rebuild() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        repo_with_origin_refs_sharing_one_source(&repo, &["work/merged-and-deleted", "develop"]);
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        let before = folded_work_items(&work_items_path);
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "-d",
                "refs/remotes/origin/work/merged-and-deleted",
            ])
            .current_dir(&repo));
        for _ in 0..2 {
            let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
            assert!(
                !summary.projection_rebuilt && summary.rebuild_trigger.is_none(),
                "{summary:?}"
            );
        }
        assert_eq!(folded_work_items(&work_items_path), before);
        assert!(
            WorkEventsIntakeStore::open(&state_path)
                .group("ref:refs/remotes/origin/work/merged-and-deleted")
                .is_some_and(|group| group.sources > 0),
            "the group waits in the ledger for a second surviving copy"
        );
    }

    #[test]
    fn ingest_reads_bucketed_local_shard() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);

        let event = event_line(
            "evt-bucketed-local",
            "work-bucketed-local",
            "Bucketed local work",
            "2026-08-13T01:00:00Z",
        );
        let hash = format!("{:x}", sha2::Sha256::digest(b"evt-bucketed-local"));
        let shard = repo
            .join(EVENTS_TREE_DIR)
            .join(&hash[..2])
            .join(format!("{hash}.jsonl"));
        std::fs::create_dir_all(shard.parent().unwrap()).expect("bucket dir");
        std::fs::write(&shard, format!("{event}\n")).expect("bucketed shard");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(summary.projection_rebuilt, "initial rebuild: {summary:?}");
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("projection");
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-bucketed-local"));
    }

    /// Every byte the intake state holds on disk: the legacy file and the
    /// grouped store beside it (#4397). `shard-scans` is left out: it is a
    /// cache of directory listings that a pass writes once a directory is two
    /// seconds old, so a slow machine writes it in the middle of a test.
    fn intake_state_files(state_path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        if let Ok(bytes) = std::fs::read(state_path) {
            files.insert(state_path.to_path_buf(), bytes);
        }
        let mut pending = vec![state_path.with_extension("")];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.file_name() == Some("shard-scans".as_ref()) {
                    continue;
                }
                if path.is_dir() {
                    pending.push(path);
                } else {
                    let bytes = std::fs::read(&path).expect("read intake state file");
                    files.insert(path, bytes);
                }
            }
        }
        assert!(
            !files.is_empty(),
            "intake state exists: {}",
            state_path.display()
        );
        files
    }

    pub(super) fn write_shard(worktree: &Path, id: &str, work_id: &str) -> PathBuf {
        let event = event_line(id, work_id, "Grouped intake work", "2026-09-15T01:00:00Z");
        let digest = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        let shard = worktree
            .join(EVENTS_TREE_DIR)
            .join(&digest[..2])
            .join(format!("{digest}.jsonl"));
        std::fs::create_dir_all(shard.parent().expect("bucket")).expect("event bucket");
        std::fs::write(&shard, format!("{event}\n")).expect("event shard");
        shard
    }

    /// Issue #5208: re-reading every unchanged shard made fleet rebuilds slow.
    /// Unchanged sources reuse their discovery read; a shard published while
    /// intake waits for its authoritative snapshot must still be read and folded.
    #[test]
    fn rebuild_reuses_prelock_reads_and_still_folds_shards_published_before_the_lock() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let shard_names = (0..3)
            .map(|index| {
                write_shard(
                    &repo,
                    &format!("evt-5208-{index}"),
                    &format!("work-5208-{index}"),
                )
                .file_name()
                .expect("shard name")
                .to_owned()
            })
            .collect::<Vec<_>>();
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");
        let late_name = std::rc::Rc::new(std::cell::RefCell::new(None));
        let late_slot = std::rc::Rc::clone(&late_name);
        let late_repo = repo.clone();
        WORK_EVENT_SOURCE_READS.with(|reads| reads.borrow_mut().clear());

        let summary =
            ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, move || {
                let late = write_shard(&late_repo, "evt-5208-late", "work-5208-late");
                *late_slot.borrow_mut() = Some(late.file_name().expect("late shard").to_owned());
            });

        assert!(summary.projection_rebuilt, "{summary:?}");
        let reads = WORK_EVENT_SOURCE_READS.with(|reads| reads.take());
        let reads_of = |name: &std::ffi::OsStr| {
            reads
                .iter()
                .filter(|path| path.file_name() == Some(name))
                .count()
        };
        for name in &shard_names {
            assert_eq!(
                reads_of(name),
                1,
                "an unchanged shard must not be re-read under works.lock: {reads:?}"
            );
        }
        let late_name = late_name.borrow().clone().expect("late shard written");
        assert_eq!(
            reads_of(&late_name),
            1,
            "a shard published before the lock must be read under it: {reads:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works)
                .expect("read rebuilt projection")
                .expect("rebuilt projection");
        for work_id in [
            "work-5208-0",
            "work-5208-1",
            "work-5208-2",
            "work-5208-late",
        ] {
            assert!(
                projection.work_items.iter().any(|item| item.id == work_id),
                "{work_id} must survive the rebuild"
            );
        }
    }

    /// Two worktrees with one shard each: two intake groups (#4397).
    fn two_worktree_fixture(temp: &Path) -> (PathBuf, PathBuf) {
        let repo = temp.join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let linked = temp.join("linked");
        run(gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-b", "linked"])
            .arg(&linked)
            .current_dir(&repo));
        write_shard(&repo, "evt-group-main", "work-group-main");
        write_shard(&linked, "evt-group-linked", "work-group-linked");
        (repo, linked)
    }

    /// A real deletion must shed its contribution, even when a same-id variant
    /// survives elsewhere. A new source published after discovery must appear.
    #[test]
    fn healthy_removal_replays_untouched_groups_and_folds_current_stores() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let removed = write_shard(&repo, "evt-variant", "work-variant-a");
        let retained = write_shard(&linked, "evt-variant", "work-variant-b");
        #[cfg(unix)]
        {
            let events_dir = linked.join(EVENTS_TREE_DIR);
            let settled = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
            for directory in std::iter::once(events_dir.clone()).chain(
                std::fs::read_dir(&events_dir)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            ) {
                std::fs::File::open(directory)
                    .unwrap()
                    .set_modified(settled)
                    .unwrap();
            }
        }
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        std::fs::remove_file(&removed).unwrap();
        let retained = retained.canonicalize().unwrap();
        WORK_EVENT_SOURCE_READS.with(|reads| reads.borrow_mut().clear());

        MATERIALIZED_LOCAL_SOURCES.with(|count| count.set(0));
        let updated =
            ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                #[cfg(unix)]
                assert_eq!(
                    MATERIALIZED_LOCAL_SOURCES.with(std::cell::Cell::get),
                    1,
                    "only the changed main group needs source descriptors before capture"
                );
                write_shard(&repo, "evt-late-replacement", "work-late-replacement");
            });
        assert!(updated.projection_rebuilt, "{updated:?}");
        let reads = WORK_EVENT_SOURCE_READS.with(|reads| reads.take());
        if cfg!(unix) {
            assert!(
                !reads.contains(&retained),
                "unchanged group reread: {reads:?}"
            );
        }
        let restart = ingest_project_work_events_paths(&repo, &works, &state);
        assert_eq!(restart.sources_rederived, 0, "both the initially skipped group and the group changed before capture must have the folded snapshot: {restart:?}");
        let fresh = temp.path().join("oracle/works.json");
        assert!(
            ingest_project_work_events_paths(&repo, &fresh, &fresh.with_file_name("state.json"))
                .projection_rebuilt
        );
        let items = |path: &Path| {
            gwt_core::workspace_projection::load_workspace_work_items_from_path(path)
                .unwrap()
                .unwrap()
                .work_items
        };
        let actual = items(&works);
        assert!(actual.iter().any(|item| item.id == "work-late-replacement"));
        assert!(actual.iter().any(|item| item.id == "work-variant-b"));
        assert!(!actual.iter().any(|item| item.id == "work-variant-a"));
        assert_eq!(actual, items(&fresh));
    }

    /// Backdates an event store's directories past the settle window, as a
    /// store that nobody wrote to for a while looks.
    #[cfg(unix)]
    fn settle_event_store(worktree: &Path) {
        let events_dir = worktree.join(EVENTS_TREE_DIR);
        let settled = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let buckets = std::fs::read_dir(&events_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        for directory in std::iter::once(events_dir).chain(buckets) {
            std::fs::File::open(directory)
                .unwrap()
                .set_modified(settled)
                .unwrap();
        }
    }

    /// Finding 60 option 2: one changed group must not make the rebuild list
    /// and stat every shard of the groups nobody touched.
    #[cfg(unix)]
    #[test]
    fn healthy_rebuild_replays_a_settled_untouched_group_from_its_stored_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let removed = write_shard(&repo, "evt-gone", "work-gone");
        write_shard(&linked, "evt-stable", "work-stable");
        settle_event_store(&linked);
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let stored_group = |state: &Path| {
            let store = WorkEventsIntakeStore::open(state);
            let name = store
                .group_names()
                .find(|name| name.starts_with(SOURCE_WORKTREE) && name.ends_with("/linked"))
                .expect("linked group")
                .to_owned();
            let file = state
                .with_extension("")
                .join("groups")
                .join(format!("{}.json", content_fingerprint(&name)));
            (
                store.group(&name).unwrap().clone(),
                std::fs::metadata(file).unwrap().modified().unwrap(),
            )
        };
        let before = stored_group(&state);
        std::fs::remove_file(&removed).unwrap();

        MATERIALIZED_LOCAL_SOURCES.with(|count| count.set(0));
        let updated = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(updated.projection_rebuilt, "{updated:?}");
        assert_eq!(
            MATERIALIZED_LOCAL_SOURCES.with(std::cell::Cell::get),
            2,
            "only the changed group is listed: once at discovery, once after capture"
        );
        assert_eq!(updated.sources_ingested, 3, "{updated:?}");
        assert_eq!(
            stored_group(&state),
            before,
            "the replayed group's stored fingerprints stay as they were"
        );
        let fresh = temp.path().join("oracle/works.json");
        assert!(
            ingest_project_work_events_paths(&repo, &fresh, &fresh.with_file_name("state.json"))
                .projection_rebuilt
        );
        let items = |path: &Path| {
            gwt_core::workspace_projection::load_workspace_work_items_from_path(path)
                .unwrap()
                .unwrap()
                .work_items
        };
        let actual = items(&works);
        assert!(!actual.iter().any(|item| item.id == "work-gone"));
        assert!(actual.iter().any(|item| item.id == "work-stable"));
        assert_eq!(actual, items(&fresh));
        let restart = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!restart.changed(), "{restart:?}");
        assert_eq!(restart.sources_rederived, 0, "{restart:?}");

        // The next change replays the group again: its payloads survived.
        let removed_again = write_shard(&repo, "evt-gone-again", "work-gone-again");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).changed());
        std::fs::remove_file(removed_again).unwrap();
        MATERIALIZED_LOCAL_SOURCES.with(|count| count.set(0));
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        assert_eq!(MATERIALIZED_LOCAL_SOURCES.with(std::cell::Cell::get), 2);
        assert!(items(&works).iter().any(|item| item.id == "work-stable"));
    }

    /// A replaced shard moves its bucket's stamp, so the group is listed and
    /// identity-checked again even when size and mtime were preserved.
    #[cfg(unix)]
    #[test]
    fn settled_group_with_a_replaced_shard_is_reread_instead_of_replayed() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let removed = write_shard(&repo, "evt-gone", "work-gone");
        let original = write_shard(&linked, "evt-external-edit", "work-before");
        settle_event_store(&linked);
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        std::fs::remove_file(removed).unwrap();
        let original_mtime = std::fs::metadata(&original).unwrap().modified().unwrap();
        let edited = std::fs::read_to_string(&original)
            .unwrap()
            .replace("work-before", "work-edited");
        let staged = original.with_extension("tmp");
        std::fs::write(&staged, edited).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&staged)
            .unwrap()
            .set_modified(original_mtime)
            .unwrap();
        std::fs::rename(staged, &original).unwrap();

        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);

        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works)
                .unwrap()
                .unwrap();
        let has = |id: &str| projection.work_items.iter().any(|item| item.id == id);
        assert!(has("work-edited") && !has("work-before"));
    }

    #[cfg(unix)]
    #[test]
    fn damaged_local_payloads_fall_back_to_live_sources() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let removed = write_shard(&repo, "evt-8121-gone", "work-8121-gone");
        let retained = write_shard(&linked, "evt-8121-stays", "work-8121-stays")
            .canonicalize()
            .unwrap();
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let file = state.with_extension("").join("local-payloads-v1");
        let mut corrupt = std::fs::read(&file).unwrap();
        *corrupt.last_mut().unwrap() ^= 1;
        std::fs::write(&file, &corrupt).unwrap();
        std::fs::remove_file(removed).unwrap();
        WORK_EVENT_SOURCE_READS.with(|reads| reads.borrow_mut().clear());
        let result = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(result.projection_rebuilt, "{result:?}");
        assert!(WORK_EVENT_SOURCE_READS.with(|reads| reads.borrow().contains(&retained)));
        assert_ne!(std::fs::read(&file).unwrap(), corrupt);
    }

    #[cfg(unix)]
    #[test]
    fn healthy_group_replay_refuses_a_projection_lost_before_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, _) = two_worktree_fixture(temp.path());
        let removed = write_shard(&repo, "evt-8121-race", "work-8121-race");
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let prior = load_work_events_intake_state(&state);
        std::fs::remove_file(removed).unwrap();
        let result =
            ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                std::fs::remove_file(&works).unwrap();
            });
        assert!(!result.projection_rebuilt, "{result:?}");
        assert!(!works.exists());
        assert_eq!(load_work_events_intake_state(&state), prior);
    }

    #[test]
    fn reload_uses_actual_bytes_after_same_length_external_replacement() {
        for seeded in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
            let (repo, linked) = two_worktree_fixture(temp.path());
            let original = write_shard(&linked, "evt-external-edit", "work-before");
            let removed = write_shard(&repo, "evt-removed", "work-removed");
            let works = temp.path().join("state/works.json");
            let state = works.with_file_name("work-events-intake.json");
            if seeded {
                assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
                std::fs::remove_file(removed).unwrap();
            }
            let result =
                ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                    let original_mtime = std::fs::metadata(&original).unwrap().modified().unwrap();
                    let merged = std::fs::read_to_string(&original)
                        .unwrap()
                        .replace("work-before", "work-edited");
                    // Exercise both an in-place edit and replacement by a different inode.
                    let dest = if seeded {
                        original.with_extension("tmp")
                    } else {
                        original.clone()
                    };
                    std::fs::write(&dest, merged).unwrap();
                    std::fs::File::options()
                        .write(true)
                        .open(&dest)
                        .unwrap()
                        .set_modified(original_mtime)
                        .unwrap();
                    if seeded {
                        std::fs::rename(dest, &original).unwrap();
                    }
                });
            assert!(result.projection_rebuilt, "{result:?}");
            let projection =
                gwt_core::workspace_projection::load_workspace_work_items_from_path(&works)
                    .unwrap()
                    .unwrap();
            assert!(
                projection
                    .work_items
                    .iter()
                    .any(|item| item.id == "work-edited"),
                "seeded={seeded}"
            );
            assert!(
                !projection
                    .work_items
                    .iter()
                    .any(|item| item.id == "work-before"),
                "seeded={seeded}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn validated_payloads_survive_a_conflict_and_are_rechecked_on_restart() {
        const CHILD: &str = "GWT_TEST_WORK_EVENTS_CONFLICT_RESTART";
        if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
            let _home = gwt_core::test_support::ScopedGwtHome::set(&root);
            let works = root.join("state/works.json");
            let state = works.with_file_name("work-events-intake.json");
            let result = ingest_project_work_events_paths(&root.join("repo"), &works, &state);
            assert!(result.projection_rebuilt, "{result:?}");
            let projection =
                gwt_core::workspace_projection::load_workspace_work_items_from_path(&works)
                    .unwrap()
                    .unwrap();
            assert!(projection
                .work_items
                .iter()
                .any(|item| item.id == "work-group-edit"));
            assert!(!projection
                .work_items
                .iter()
                .any(|item| matches!(item.id.as_str(), "work-group-main" | "work-gone")));
            let linked = root.join("linked").canonicalize().unwrap();
            let reads = WORK_EVENT_SOURCE_READS.with(|r| r.take());
            assert_eq!(
                reads.iter().filter(|p| p.starts_with(&linked)).count(),
                0,
                "{} total raw reads on restart",
                reads.len()
            );
            assert_eq!(
                reads.len(),
                1,
                "only the externally edited source must be read"
            );
            assert!(
                reads
                    .iter()
                    .any(|p| p.starts_with(root.join("repo").canonicalize().unwrap())),
                "the externally edited group was not read from disk"
            );
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let source = write_shard(&repo, "evt-group-main", "work-group-main");
        let removed = write_shard(&repo, "evt-gone", "work-gone");
        for i in 0..4 {
            write_shard(
                &linked,
                &format!("evt-stable-{i}"),
                &format!("work-stable-{i}"),
            );
        }
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let prior = load_work_events_intake_state(&state);
        let original_bytes = std::fs::read(&source).unwrap();
        let cache = state.with_extension("").join("local-payloads-v1");
        std::fs::remove_file(&cache).unwrap(); // Existing index from an older executable.
        std::fs::remove_file(&removed).unwrap();
        let mut winning_bytes = std::fs::read(&works).unwrap();
        winning_bytes.push(b'\n');
        let writer_bytes = winning_bytes.clone();
        let writer_path = works.clone();
        AFTER_REBUILD_SOURCES_LOADED.with(|slot| {
            slot.replace(Some(Box::new(move || {
                gwt_core::atomic_file::write_atomic(&writer_path, &writer_bytes).unwrap();
            })))
        });
        WORK_EVENT_SOURCE_READS.with(|r| r.borrow_mut().clear());
        // A conflict that outlasts the publication retries ends the pass.
        REBUILD_PUBLICATION_RETRIES_OVERRIDE.with(|retries| retries.set(Some(0)));
        let conflicted = ingest_project_work_events_paths(&repo, &works, &state);
        REBUILD_PUBLICATION_RETRIES_OVERRIDE.with(|retries| retries.set(None));
        assert!(
            !conflicted.projection_rebuilt && conflicted.state_bytes_written == 0,
            "{conflicted:?}"
        );
        assert_eq!(std::fs::read(&works).unwrap(), winning_bytes);
        assert_eq!(load_work_events_intake_state(&state), prior);
        assert_eq!(WORK_EVENT_SOURCE_READS.with(|r| r.borrow().len()), 6);
        assert_eq!(std::fs::read(&source).unwrap(), original_bytes);
        assert!(!removed.exists());
        let cached_before_restart = cache.is_file();
        let old = std::fs::metadata(&source).unwrap().modified().unwrap();
        let bytes = std::fs::read_to_string(&source).unwrap();
        std::fs::write(&source, bytes.replace("work-group-main", "work-group-edit")).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let test = concat!(
            "project_work_events::tests::",
            "validated_payloads_survive_a_conflict_and_are_rechecked_on_restart"
        );
        let child = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, temp.path())
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(
            cached_before_restart,
            "the conflicting pass must publish its validated inputs"
        );
    }

    /// Finding 60 option 1: a Works writer during the source reload no longer
    /// discards the reload, and an event stored after its source was read is
    /// back before the same ingest call returns.
    #[test]
    fn rebuild_conflict_republishes_and_reads_the_event_written_while_sources_loaded() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let removed = write_shard(&repo, "evt-gone", "work-gone");
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        std::fs::remove_file(&removed).unwrap();
        let mut winning_bytes = std::fs::read(&works).unwrap();
        winning_bytes.push(b'\n');
        let writer_path = works.clone();
        AFTER_REBUILD_SOURCES_LOADED.with(|slot| {
            slot.replace(Some(Box::new(move || {
                write_shard(&linked, "evt-late", "work-late");
                gwt_core::atomic_file::write_atomic(&writer_path, &winning_bytes).unwrap();
            })))
        });

        let summary = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(
            summary.projection_rebuilt && summary.republished_after_conflict,
            "{summary:?}"
        );
        assert!(summary.load_error.is_none(), "{summary:?}");
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works)
                .unwrap()
                .unwrap();
        let has = |id: &str| projection.work_items.iter().any(|item| item.id == id);
        assert!(has("work-group-main") && has("work-group-linked"));
        assert!(!has("work-gone"), "the deleted source sheds its Work");
        assert!(
            has("work-late"),
            "the event stored after its source was read must be ingested by the follow-up pass"
        );
        let settled = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!settled.changed(), "{settled:?}");
    }

    #[test]
    fn rebuild_rechecks_remote_ref_after_discovery() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let git = |args: &[&str]| {
            run(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&repo));
        };
        git(&["checkout", "-b", "remote-history"]);
        let old = write_shard(&repo, "evt-before-ref-move", "work-before-ref-move");
        git(&["add", "-f", ".gwt/work/events"]);
        git(&["commit", "-m", "before ref move"]);
        git(&["update-ref", "refs/remotes/origin/moving", "HEAD"]);
        std::fs::remove_file(&old).unwrap();
        let new = write_shard(&repo, "evt-after-ref-move", "work-after-ref-move");
        git(&["add", "-f", "-A", ".gwt/work/events"]);
        git(&["commit", "-m", "after ref move"]);
        git(&["checkout", "main"]);
        assert!(!old.exists() && !new.exists());
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");
        let summary =
            ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                git(&["update-ref", "refs/remotes/origin/moving", "remote-history"]);
            });
        assert!(summary.projection_rebuilt, "{summary:?}");
        let restart = ingest_project_work_events_paths(&repo, &works, &state);
        assert_eq!(
            restart.sources_rederived, 0,
            "the snapshot must identify the folded ref tip: {restart:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works)
                .unwrap()
                .unwrap();
        let ids = projection
            .work_items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>();
        assert!(ids.contains(&"work-after-ref-move"));
        assert!(!ids.contains(&"work-before-ref-move"));
    }

    /// Issue #4397 AC-1: a pass re-derives and rewrites only the groups whose
    /// sources changed.
    #[test]
    fn unchanged_groups_are_neither_rederived_nor_rewritten() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");

        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(first.projection_rebuilt, "{first:?}");
        assert!(first.state_sources >= 2, "{first:?}");

        let unchanged = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(unchanged.sources_rederived, 0, "{unchanged:?}");
        assert_eq!(unchanged.state_bytes_written, 0, "{unchanged:?}");
        assert_eq!(unchanged.sources_skipped, 2, "{unchanged:?}");

        write_shard(&linked, "evt-group-linked-2", "work-group-linked-2");
        let added = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!added.projection_rebuilt, "{added:?}");
        assert_eq!(added.sources_ingested, 1, "{added:?}");
        assert_eq!(
            added.sources_rederived, 2,
            "only the linked worktree group is re-derived: {added:?}"
        );
        assert_eq!(added.state_sources, first.state_sources + 1, "{added:?}");
        assert!(
            added.state_bytes_written > 0 && added.state_bytes_written < added.state_bytes,
            "the unchanged group is not rewritten: {added:?}"
        );
    }

    /// Issue #4397 AC-3: after an addition, a deletion and a change, the
    /// incrementally maintained state equals a from-scratch derivation.
    #[test]
    fn incremental_state_matches_a_full_rederivation() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, linked) = two_worktree_fixture(temp.path());
        let work_items_path = temp.path().join("state/works.json");
        // A store nobody wrote to for the settle window is the usual state, and
        // a slow run reaches it by itself; backdate it so every run does.
        #[cfg(unix)]
        settle_event_store(&repo);
        let state_path = temp.path().join("state/work-events-intake.json");
        ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        let assert_matches_fresh = |label: &str| {
            let fresh_dir = temp.path().join(format!("fresh-{label}"));
            let fresh_state = fresh_dir.join("work-events-intake.json");
            let fresh = ingest_project_work_events_paths(
                &repo,
                &fresh_dir.join("works.json"),
                &fresh_state,
            );
            assert!(fresh.projection_rebuilt, "{label}: {fresh:?}");
            assert_eq!(
                load_work_events_intake_state(&state_path),
                load_work_events_intake_state(&fresh_state),
                "{label}"
            );
        };

        let added = write_shard(&linked, "evt-group-added", "work-group-added");
        let addition = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!addition.projection_rebuilt, "{addition:?}");
        assert_matches_fresh("addition");

        std::fs::remove_file(&added).expect("delete shard");
        let deletion = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(deletion.projection_rebuilt, "{deletion:?}");
        assert_matches_fresh("deletion");

        // Shards are immutable, so a change is a replacement: it moves the
        // bucket's stamp, as a checkout does. Rewriting the file in place
        // leaves the stamp alone and is invisible once the store has settled.
        let main_shard = write_shard(&repo, "evt-group-main", "work-group-main");
        let staged = main_shard.with_extension("tmp");
        std::fs::copy(&main_shard, &staged).expect("stage shard");
        std::fs::File::options()
            .write(true)
            .open(&staged)
            .expect("open staged shard")
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .expect("touch staged shard");
        std::fs::rename(&staged, &main_shard).expect("replace shard");
        let touched = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        // Issue #8631: the same event under a new mtime. Only a store that had
        // settled by the previous pass left a record to compare it with.
        assert!(!cfg!(unix) || !touched.projection_rebuilt, "{touched:?}");
        assert_matches_fresh("touch");

        std::fs::remove_file(&main_shard).expect("remove shard");
        write_shard(&repo, "evt-group-main", "work-group-main-variant");
        let change = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(change.projection_rebuilt, "{change:?}");
        assert_matches_fresh("change");
    }

    /// A main worktree and a detached linked one, both holding the shards of
    /// `shared`, ingested once from settled stores.
    #[cfg(unix)]
    struct GoneWorktree {
        temp: tempfile::TempDir,
        repo: PathBuf,
        linked: PathBuf,
        works: PathBuf,
        state: PathBuf,
    }

    #[cfg(unix)]
    impl GoneWorktree {
        fn new(shared: &[&str]) -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&repo).expect("repo dir");
            init_repo(&repo);
            for id in shared {
                write_shard(&repo, id, &format!("work-{id}"));
            }
            let works = temp.path().join("state/works.json");
            let state = works.with_file_name("work-events-intake.json");
            let fixture = Self {
                linked: temp.path().join("linked"),
                temp,
                repo,
                works,
                state,
            };
            fixture.add_linked(&["--detach"], shared);
            fixture
        }

        fn add_linked(&self, branch: &[&str], shards: &[&str]) {
            run(gwt_core::process::hidden_command("git")
                .args(["worktree", "add", "--force"])
                .args(branch)
                .arg(&self.linked)
                .current_dir(&self.repo));
            for id in shards {
                write_shard(&self.linked, id, &format!("work-{id}"));
            }
        }

        fn remove_linked(&self) {
            run(gwt_core::process::hidden_command("git")
                .args(["worktree", "remove", "--force"])
                .arg(&self.linked)
                .current_dir(&self.repo));
        }

        fn ingest(&self) -> WorkEventsIngestSummary {
            for worktree in [&self.repo, &self.linked] {
                if worktree.join(EVENTS_TREE_DIR).is_dir() {
                    settle_event_store(worktree);
                }
            }
            ingest_project_work_events_paths(&self.repo, &self.works, &self.state)
        }

        /// The state and the Works a derivation from scratch arrives at.
        fn assert_matches_fresh(&self, label: &str) {
            let fresh = self.temp.path().join(label).join("works.json");
            let fresh_state = fresh.with_file_name("work-events-intake.json");
            ingest_project_work_events_paths(&self.repo, &fresh, &fresh_state);
            assert_eq!(
                load_work_events_intake_state(&self.state),
                load_work_events_intake_state(&fresh_state),
                "{label}"
            );
            assert_eq!(folded_work_items(&self.works), folded_work_items(&fresh));
        }
    }

    #[cfg(unix)]
    fn assert_incremental(summary: &WorkEventsIngestSummary) {
        assert!(
            !summary.projection_rebuilt && summary.rebuild_trigger.is_none(),
            "{summary:?}"
        );
    }

    /// Issue #8631: removing a worktree must not derive the whole history
    /// again when the worktrees that remain hold the same events.
    #[cfg(unix)]
    #[test]
    fn removed_worktree_whose_events_survive_keeps_the_pass_incremental() {
        let fixture = GoneWorktree::new(&["evt-a", "evt-b"]);
        let _home = gwt_core::test_support::ScopedGwtHome::set(fixture.temp.path());
        assert!(fixture.ingest().projection_rebuilt);
        fixture.remove_linked();

        assert_incremental(&fixture.ingest());
        fixture.assert_matches_fresh("removed");
        let quiet = fixture.ingest();
        assert_incremental(&quiet);
        assert_eq!(quiet.sources_rederived, 0, "{quiet:?}");
    }

    /// A worktree on a detached volume took nothing with it, so the pass keeps
    /// its history. A rebuild for another reason cannot read it and folds it
    /// again once the volume is back.
    #[cfg(unix)]
    #[test]
    fn offline_worktree_keeps_its_events_until_it_returns() {
        let mut fixture = GoneWorktree::new(&["evt-a"]);
        let _home = gwt_core::test_support::ScopedGwtHome::set(fixture.temp.path());
        fixture.remove_linked();
        let volume = dunce::canonicalize(fixture.temp.path())
            .expect("canonical temp")
            .join("volume");
        fixture.linked = volume.join("linked");
        fixture.add_linked(&["--detach"], &["evt-a", "evt-volume"]);
        fixture.ingest();
        let has_volume_event = || {
            folded_work_items(&fixture.works)
                .to_string()
                .contains("work-evt-volume")
        };
        assert!(has_volume_event());

        let detached = fixture.temp.path().join("detached");
        std::fs::rename(&volume, &detached).expect("detach the volume");
        for _ in 0..2 {
            assert_incremental(&fixture.ingest());
            assert!(has_volume_event());
        }

        std::fs::remove_file(&fixture.works).expect("lose the projection");
        assert!(fixture.ingest().projection_rebuilt);
        assert!(!has_volume_event(), "a rebuild reads what is reachable");

        std::fs::rename(&detached, &volume).expect("attach the volume");
        fixture.ingest();
        assert!(has_volume_event(), "the returned worktree is read again");
    }

    /// A landed branch's worktree is removed while no other worktree has its
    /// events yet: the ref that merged it does.
    #[cfg(unix)]
    #[test]
    fn removed_worktree_whose_events_landed_in_a_ref_keeps_the_pass_incremental() {
        let fixture = GoneWorktree::new(&["evt-a"]);
        let _home = gwt_core::test_support::ScopedGwtHome::set(fixture.temp.path());
        write_shard(&fixture.linked, "evt-landed", "work-evt-landed");
        run(gwt_core::process::hidden_command("git")
            .args(["add", "-f", EVENTS_TREE_DIR])
            .current_dir(&fixture.linked));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "landed"])
            .current_dir(&fixture.linked));
        let ref_update = |name: &str| {
            run(gwt_core::process::hidden_command("git")
                .args(["update-ref", name, "HEAD"])
                .current_dir(&fixture.linked));
        };
        ref_update("refs/remotes/origin/develop");
        assert!(fixture.ingest().projection_rebuilt);
        fixture.remove_linked();

        assert_incremental(&fixture.ingest());
        let items = folded_work_items(&fixture.works).to_string();
        assert!(items.contains("work-evt-landed"), "{items}");
    }

    /// An event only the removed worktree held leaves the history, which only
    /// a rebuild can do. The same id with another payload is no copy of it.
    #[cfg(unix)]
    #[test]
    fn removed_worktree_with_an_event_of_its_own_still_rebuilds() {
        for variant in [None, Some("work-evt-own-of-another-size")] {
            let fixture = GoneWorktree::new(&["evt-a"]);
            let _home = gwt_core::test_support::ScopedGwtHome::set(fixture.temp.path());
            write_shard(&fixture.linked, "evt-own", "work-evt-own");
            if let Some(work) = variant {
                write_shard(&fixture.repo, "evt-own", work);
            }
            fixture.ingest();
            fixture.remove_linked();

            let summary = fixture.ingest();
            assert!(summary.projection_rebuilt, "{variant:?}: {summary:?}");
            assert_eq!(
                summary.rebuild_trigger.expect("trigger").cause,
                WorkEventsRebuildCause::WorktreeVanished
            );
            fixture.assert_matches_fresh("own");
        }
    }

    /// An intake checkout is removed and created again under the same name
    /// between two passes: every file has a new mtime, no event is new.
    #[cfg(unix)]
    #[test]
    fn recreated_worktree_keeps_the_pass_incremental_and_folds_new_events() {
        let fixture = GoneWorktree::new(&["evt-a", "evt-b"]);
        let _home = gwt_core::test_support::ScopedGwtHome::set(fixture.temp.path());
        fixture.ingest();
        fixture.remove_linked();
        // `evt-b` is gone from this checkout but survives in the main one.
        fixture.add_linked(&["--detach"], &["evt-a", "evt-new"]);

        let summary = fixture.ingest();
        assert_incremental(&summary);
        assert_eq!(summary.sources_ingested, 1, "{summary:?}");
        let items = folded_work_items(&fixture.works).to_string();
        for work in ["work-evt-a", "work-evt-b", "work-evt-new"] {
            assert!(items.contains(work), "{work}: {items}");
        }
        let quiet = fixture.ingest();
        assert_incremental(&quiet);
        assert_eq!(quiet.sources_rederived, 0, "{quiet:?}");
        fixture.assert_matches_fresh("recreated");
    }

    /// On another branch the same sources can belong to another container.
    #[cfg(unix)]
    #[test]
    fn worktree_recreated_on_another_branch_still_rebuilds() {
        let fixture = GoneWorktree::new(&["evt-a"]);
        let _home = gwt_core::test_support::ScopedGwtHome::set(fixture.temp.path());
        fixture.ingest();
        fixture.remove_linked();
        fixture.add_linked(&["-b", "other"], &["evt-a"]);

        let summary = fixture.ingest();
        assert_eq!(
            summary.rebuild_trigger.expect("trigger").cause,
            WorkEventsRebuildCause::WorktreeSourceChanged
        );
        fixture.assert_matches_fresh("branch");
    }

    /// The legacy log is no immutable shard: an older version only counts as
    /// surviving where the same version is.
    #[cfg(unix)]
    #[test]
    fn removed_worktree_needs_its_version_of_the_legacy_log_to_survive() {
        for survives in [true, false] {
            let fixture = GoneWorktree::new(&["evt-a"]);
            let _home = gwt_core::test_support::ScopedGwtHome::set(fixture.temp.path());
            let line = event_line(
                "evt-legacy",
                "work-legacy",
                "Legacy",
                "2026-08-12T04:07:00Z",
            );
            std::fs::write(fixture.linked.join(EVENTS_TREE_PATH), format!("{line}\n")).unwrap();
            if survives {
                std::fs::write(fixture.repo.join(EVENTS_TREE_PATH), format!("{line}\n")).unwrap();
            }
            fixture.ingest();
            fixture.remove_linked();
            let summary = fixture.ingest();
            assert_eq!(summary.projection_rebuilt, !survives, "{summary:?}");
            fixture.assert_matches_fresh("legacy");
        }
    }

    /// Issue #4397 AC-5: a legacy flat `work-events-intake.json` migrates in
    /// place — no rebuild, no fingerprint lost — and the next pass is gated.
    #[test]
    fn legacy_flat_intake_state_migrates_without_rebuild() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (repo, _linked) = two_worktree_fixture(temp.path());
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        let migrated = load_work_events_intake_state(&state_path);
        std::fs::remove_dir_all(temp.path().join("state/work-events-intake"))
            .expect("drop grouped store");
        std::fs::write(&state_path, serde_json::to_vec_pretty(&migrated).unwrap())
            .expect("legacy state");

        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!first.projection_rebuilt, "{first:?}");
        assert_eq!(first.sources_ingested, 0, "{first:?}");
        assert_eq!(first.sources_rederived, 2, "{first:?}");
        assert!(!state_path.exists(), "legacy file retired after migration");
        assert_eq!(load_work_events_intake_state(&state_path), migrated);

        let second = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(second.sources_rederived, 0, "{second:?}");
        assert_eq!(second.state_bytes_written, 0, "{second:?}");
    }

    #[test]
    fn shard_validation_rejects_digest_in_wrong_bucket() {
        let event = event_line(
            "evt-wrong-bucket",
            "work-wrong-bucket",
            "Wrong bucket",
            "2026-08-13T01:30:00Z",
        );
        let hash = format!("{:x}", sha2::Sha256::digest(b"evt-wrong-bucket"));
        let wrong_bucket = if &hash[..2] == "00" { "01" } else { "00" };
        let path = Path::new(EVENTS_TREE_DIR)
            .join(wrong_bucket)
            .join(format!("{hash}.jsonl"));

        let error = validate_work_event_shard(&path, format!("{event}\n").as_bytes())
            .expect_err("wrong digest bucket must fail closed");
        assert!(error.to_string().contains("bucket"), "{error}");
    }

    #[test]
    fn first_run_empty_source_set_preserves_existing_projection() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut projection = gwt_core::workspace_projection::WorkItemsProjection::empty(now);
        projection.apply_event(gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Start,
            "work-first-run-preserved",
            now,
        ));
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &work_items_path,
            &projection,
        )
        .expect("seed projection");
        let projection_before = std::fs::read(&work_items_path).expect("projection before");
        let state = WorkEventsIntakeState::default();
        save_work_events_intake_state(&state_path, &state).expect("seed state without source list");
        let state_before = intake_state_files(&state_path);

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(!summary.projection_rebuilt, "must defer: {summary:?}");
        assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
        assert_eq!(intake_state_files(&state_path), state_before);
    }

    #[test]
    fn origin_ref_discovery_ignores_recognized_writer_temp_residue() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/ref-temp-residue"])
            .current_dir(&repo));
        let id = "evt-ref-temp-residue";
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        let events_dir = repo.join(EVENTS_TREE_DIR);
        std::fs::create_dir_all(&events_dir).expect("event store");
        std::fs::write(
            events_dir.join(format!("{hash}.jsonl")),
            format!(
                "{}\n",
                event_line(
                    id,
                    "work-ref-temp-residue",
                    "Ref writer temp residue",
                    "2026-08-12T07:05:00Z",
                )
            ),
        )
        .expect("canonical flat compatibility shard");
        let residue = events_dir.join(format!(".{hash}.jsonl.create-123-concurrent"));
        std::fs::write(&residue, b"incomplete writer temp bytes").expect("writer temp residue");
        run(gwt_core::process::hidden_command("git")
            .args(["add", ".gwt/work/events"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["add", "-f"])
            .arg(&residue)
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "ref shard with temp residue"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/work/ref-temp-residue",
                "HEAD",
            ])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "main"])
            .current_dir(&repo));
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            summary.projection_rebuilt,
            "recognized temp is ignored: {summary:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-ref-temp-residue"));
    }

    #[test]
    fn local_source_discovery_ignores_only_recognized_writer_temp_residue() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let id = "evt-temp-residue";
        let hash = format!("{:x}", sha2::Sha256::digest(id.as_bytes()));
        let events_dir = repo.join(EVENTS_TREE_DIR);
        std::fs::create_dir_all(&events_dir).expect("event store");
        std::fs::write(
            events_dir.join(format!("{hash}.jsonl")),
            format!(
                "{}\n",
                event_line(
                    id,
                    "work-temp-residue",
                    "Writer temp residue",
                    "2026-08-12T07:00:00Z",
                )
            ),
        )
        .expect("canonical shard");
        std::fs::write(
            events_dir.join(format!(".{hash}.jsonl.create-123-concurrent")),
            b"incomplete writer temp bytes",
        )
        .expect("writer temp residue");
        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            summary.projection_rebuilt,
            "recognized temp is ignored: {summary:?}"
        );
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-temp-residue"));
    }

    #[test]
    fn legacy_home_state_prevents_ingest_rebuild_from_readable_events() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        write_shard(&repo, "evt-legacy-layout", "work-legacy-layout");
        let legacy =
            gwt_core::paths::gwt_project_dir_for_repo_path(&repo).join("workspace/work_items.json");
        let bytes = br#"{"updated_at":"2026-08-12T07:00:00Z","work_items":[]}"#;
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, bytes).unwrap();
        let works = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo);
        let state = works.with_file_name("work-events-intake.json");

        let result = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(
            !result.projection_rebuilt,
            "legacy layout must not trigger recovery"
        );
        assert!(!result.changed());
        let error = result.load_error.expect("legacy layout must be reported");
        assert_eq!(error.path, legacy);
        assert!(error.message.contains("v9.106.0"));
        assert_eq!(std::fs::read(&legacy).unwrap(), bytes);
        assert!(!works.exists());
        assert!(!works.with_file_name("current.json").exists());
        assert!(!state.exists());
    }

    #[test]
    fn unreadable_current_state_prevents_startup_ingest_writes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        write_shard(&repo, "evt-no-overwrite", "work-no-overwrite");
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");
        let current = works.with_file_name("current.json");
        std::fs::create_dir_all(&current).expect("unreadable current fixture");

        let result = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(
            !result.changed(),
            "unreadable current must stop startup writers"
        );
        assert!(!works.exists(), "do not create a new canonical Work state");
        assert!(current.is_dir());
    }

    #[test]
    fn recovery_recognizes_only_an_unchanged_moved_worktree_group() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let mut inventory = crate::worktree_inventory::enumerate_worktrees(&repo, None).unwrap();
        let old = temp.path().join("old");
        let new = temp.path().join("new");
        inventory[0].path = old.clone();
        let shard = write_shard(&old, "evt-move", "work-move");
        let shard = shard.strip_prefix(&old).unwrap().to_path_buf();
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");
        let ingest = |entries: &[crate::worktree_inventory::WorktreeEntry]| {
            ingest_project_work_events_paths_with_inventory(&repo, &works, &state, Some(entries))
        };
        assert!(ingest(&inventory).projection_rebuilt);
        std::fs::write(&works, b"{").unwrap();
        std::fs::rename(&old, &new).unwrap();
        inventory[0].path = new.clone();
        let aside = temp.path().join("aside.jsonl");
        std::fs::rename(new.join(&shard), &aside).unwrap();
        assert!(
            !ingest(&inventory).projection_rebuilt,
            "its event did not come along"
        );
        std::fs::rename(&aside, new.join(&shard)).unwrap();
        let moved = ingest(&inventory);
        assert!(moved.projection_rebuilt, "{moved:?}");
        assert!(moved.load_error.is_none());
        assert!(!ingest(&inventory).projection_rebuilt);
    }

    #[test]
    fn corrupt_projection_is_not_rebuilt_after_a_known_source_disappears() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        write_shard(&repo, "evt-kept", "work-kept");
        let removed = write_shard(&repo, "evt-lost", "work-lost");
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let intake_before = load_work_events_intake_state(&state);
        let corrupt = b"{\"work_items\":";
        std::fs::write(&works, corrupt).expect("corrupt projection");
        let result =
            ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                std::fs::remove_file(removed).expect("remove known source after discovery");
            });

        assert!(
            !result.projection_rebuilt,
            "partial history is not recovery"
        );
        assert_eq!(std::fs::read(&works).unwrap(), corrupt);
        assert_eq!(load_work_events_intake_state(&state), intake_before);
        // The subsequent pass must also refuse a source already absent at discovery.
        let retry = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!retry.projection_rebuilt);
        assert_eq!(std::fs::read(&works).unwrap(), corrupt);
        assert_eq!(load_work_events_intake_state(&state), intake_before);
    }

    /// Worktrees are removed once their branch is merged. That must not stand
    /// in the way of a recovery, unless one took an event with it.
    #[test]
    fn corrupt_projection_is_rebuilt_after_a_worktree_whose_events_are_held_elsewhere_is_gone() {
        for (extra, recovers) in [(None, true), (Some("evt-only-there"), false)] {
            let temp = tempfile::tempdir().expect("tempdir");
            let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&repo).expect("repo dir");
            init_repo(&repo);
            write_shard(&repo, "evt-shared", "work-shared");
            let merged = temp.path().join("merged");
            run(gwt_core::process::hidden_command("git")
                .args(["worktree", "add", "-q", "-b", "work/merged"])
                .arg(&merged)
                .current_dir(&repo));
            write_shard(&merged, "evt-shared", "work-shared");
            if let Some(extra) = extra {
                write_shard(&merged, extra, "work-only-there");
            }
            let works = temp.path().join("state/works.json");
            let state = temp.path().join("state/work-events-intake.json");
            assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
            run(gwt_core::process::hidden_command("git")
                .args(["worktree", "remove", "--force"])
                .arg(&merged)
                .current_dir(&repo));
            std::fs::write(&works, b"{\"work_items\":").expect("corrupt projection");

            let result = ingest_project_work_events_paths(&repo, &works, &state);

            assert_eq!(result.projection_rebuilt, recovers, "{extra:?}");
        }
    }

    /// Finder writes its marker into every folder it shows.
    #[test]
    fn a_file_manager_marker_in_the_event_store_is_not_a_damaged_event() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let shard = write_shard(&repo, "evt-kept", "work-kept");
        let bucket = shard.parent().unwrap();
        for directory in [bucket, bucket.parent().unwrap()] {
            std::fs::write(directory.join(".DS_Store"), b"marker").expect("marker");
        }
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");

        let result = ingest_project_work_events_paths(&repo, &works, &state);

        assert!(result.projection_rebuilt);
        assert_eq!(result.events_applied, 1);
    }

    #[test]
    fn corrupt_projection_is_not_rebuilt_after_local_lifecycle_disappears_before_lock() {
        use gwt_core::workspace_projection::{WorkEvent, WorkEventKind};

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        write_shard(&repo, "evt-kept", "work-kept");
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        let close_path = works.with_file_name("work-events-closed.jsonl");
        std::fs::create_dir_all(works.parent().unwrap()).unwrap();
        let done = WorkEvent::new(
            WorkEventKind::Done,
            "work-kept",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        std::fs::write(&close_path, serde_json::to_vec(&done).unwrap()).unwrap();
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let intake_before = load_work_events_intake_state(&state);
        let corrupt = b"{\"work_items\":";
        std::fs::write(&works, corrupt).unwrap();

        let result =
            ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                std::fs::remove_file(&close_path).unwrap();
            });

        assert!(
            !result.projection_rebuilt,
            "partial history is not recovery"
        );
        assert!(result.load_error.is_some());
        assert_eq!(std::fs::read(&works).unwrap(), corrupt);
        assert_eq!(load_work_events_intake_state(&state), intake_before);
    }

    #[test]
    fn missing_close_proof_rebuilds_current_intake_from_complete_history() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, WorkEvent, WorkEventKind, WorkspaceStatusCategory,
            MAX_INLINE_WORK_EVENTS,
        };

        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let events = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(events.parent().unwrap()).unwrap();
        let start =
            gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-11-08T00:00:00Z").unwrap();
        let mut shared = vec![WorkEvent::new(WorkEventKind::Start, "closed-work", start)];
        for index in 0..=MAX_INLINE_WORK_EVENTS {
            shared.push(WorkEvent::new(
                WorkEventKind::Update,
                "closed-work",
                start + time::Duration::seconds(index as i64 + 2),
            ));
        }
        shared.push(WorkEvent::new(
            WorkEventKind::Start,
            "appended-close-work",
            start,
        ));
        let shared_bytes = shared
            .iter()
            .map(|event| format!("{}\n", serde_json::to_string(event).unwrap()))
            .collect::<String>();
        std::fs::write(&events, &shared_bytes).unwrap();
        let works = temp.path().join("state/works.json");
        let state = temp.path().join("state/work-events-intake.json");
        let closes = temp.path().join("state/work-events-closed.jsonl");
        std::fs::create_dir_all(closes.parent().unwrap()).unwrap();
        let mut done = WorkEvent::new(
            WorkEventKind::Done,
            "closed-work",
            start + time::Duration::seconds(1),
        );
        done.status_category = Some(WorkspaceStatusCategory::Done);
        let pause = WorkEvent::new(WorkEventKind::Pause, "closed-work", start);
        let close_bytes = format!(
            "{}\n{}\n",
            serde_json::to_string(&pause).unwrap(),
            serde_json::to_string(&done).unwrap()
        );
        std::fs::write(&closes, &close_bytes).unwrap();
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let current = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert!(current.work_items[0]
            .events
            .iter()
            .all(|event| event.id != pause.id));
        assert!(!ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);

        let proof = works.with_extension("close-proofs.json");
        std::fs::remove_file(&proof).unwrap();
        let works_before = std::fs::read(&works).unwrap();
        let state_before = intake_state_files(&state);
        // Missing known history is not permission to replace a valid Work.
        let saved_events = temp.path().join("saved-events.jsonl");
        std::fs::rename(&events, &saved_events).unwrap();
        let refused = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!refused.projection_rebuilt, "{refused:?}");
        assert_eq!(
            refused
                .rebuild_trigger
                .as_ref()
                .map(|trigger| trigger.cause),
            Some(WorkEventsRebuildCause::CloseProofMismatch),
            "a refused rebuild still records why it was demanded"
        );
        assert!(refused.load_error.is_some(), "{refused:?}");
        assert_eq!(std::fs::read(&works).unwrap(), works_before);
        assert_eq!(intake_state_files(&state), state_before);
        assert!(!proof.exists());
        std::fs::rename(&saved_events, &events).unwrap();

        let repaired = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(repaired.projection_rebuilt, "{repaired:?}");
        assert!(repaired.load_error.is_none(), "{repaired:?}");
        let restored = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert_eq!(
            restored.work_items[0].status_category,
            WorkspaceStatusCategory::Done
        );
        assert_eq!(restored.work_items[0].completed_at, Some(done.updated_at));
        assert!(proof.is_file());
        assert_eq!(std::fs::read_to_string(&events).unwrap(), shared_bytes);
        assert_eq!(std::fs::read_to_string(&closes).unwrap(), close_bytes);
        let no_op = ingest_project_work_events_paths(&repo, &works, &state);
        assert!(!no_op.projection_rebuilt, "{no_op:?}");
        assert_eq!(no_op.sources_ingested, 0);

        // A proof lost after admission must not be replaced by either a
        // partial incremental fold or a rebuild selected by source deletion.
        for delete_source in [false, true] {
            let works_before = std::fs::read(&works).unwrap();
            let state_before = intake_state_files(&state);
            if delete_source {
                std::fs::rename(&events, &saved_events).unwrap();
            } else {
                write_shard(&repo, "pending-proof-event", "pending-work");
            }
            let raced =
                ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                    std::fs::remove_file(&proof).unwrap()
                });
            assert_eq!(
                raced.sources_ingested, 0,
                "delete={delete_source}: {raced:?}"
            );
            assert_eq!(std::fs::read(&works).unwrap(), works_before);
            assert_eq!(intake_state_files(&state), state_before);
            assert!(!proof.exists());
            if delete_source {
                std::fs::rename(&saved_events, &events).unwrap();
            }
            let retry = ingest_project_work_events_paths(&repo, &works, &state);
            assert!(retry.projection_rebuilt, "{retry:?}");
            assert!(retry.load_error.is_none(), "{retry:?}");
            assert_eq!(std::fs::read_to_string(&closes).unwrap(), close_bytes);
        }

        // A producer can append its Done after intake cached the earlier
        // close log. Explicit repair must accept that exact recorded prefix.
        let local_key = format!(
            "{SOURCE_LOCAL_LIFECYCLE}{}",
            works
                .parent()
                .unwrap()
                .join("work-events-closed.jsonl")
                .display()
        );
        assert!(load_work_events_intake_state(&state)
            .is_current(&local_key, &content_fingerprint(&close_bytes)));
        let mut appended_done = WorkEvent::new(
            WorkEventKind::Done,
            "appended-close-work",
            start + time::Duration::seconds(1000),
        );
        appended_done.status_category = Some(WorkspaceStatusCategory::Done);
        let appended = format!(
            "{close_bytes}{}\n",
            serde_json::to_string(&appended_done).unwrap()
        );
        let works_before = std::fs::read(&works).unwrap();
        let proof_before = std::fs::read(&proof).unwrap();
        let cache_before = intake_state_files(&state);
        std::fs::write(
            &closes,
            appended.replacen(&done.id, "mutated-recorded-close", 1),
        )
        .unwrap();
        assert!(
            repair_project_work_events_paths(
                &repo,
                &works,
                &state,
                "appended-close-work",
                &|_| Ok(()),
                &|| Ok(()),
            )
            .is_err(),
            "append cannot authorize mutation of the cached prefix"
        );
        assert_eq!(std::fs::read(&works).unwrap(), works_before);
        assert_eq!(std::fs::read(&proof).unwrap(), proof_before);
        assert_eq!(intake_state_files(&state), cache_before);
        std::fs::write(&closes, &appended).unwrap();
        let repaired = repair_project_work_events_paths(
            &repo,
            &works,
            &state,
            "appended-close-work",
            &|candidate| {
                assert_eq!(
                    candidate
                        .work_items
                        .iter()
                        .find(|item| item.id == "appended-close-work")
                        .unwrap()
                        .completed_at,
                    Some(appended_done.updated_at),
                );
                Ok(())
            },
            &|| Ok(()),
        )
        .expect("an exact cached newline-delimited close prefix permits explicit repair");
        assert!(repaired.projection_rebuilt);
        assert_eq!(std::fs::read_to_string(&closes).unwrap(), appended);
        assert_eq!(std::fs::read_to_string(&events).unwrap(), shared_bytes);
    }

    #[test]
    fn projection_parse_failure_requires_rebuild_with_current_version_and_fingerprints() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let events_path = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(events_path.parent().unwrap()).expect("work event dir");
        let content = format!(
            "{}\n",
            event_line(
                "evt-parse-recovery",
                "work-parse-recovery",
                "Projection parse recovery",
                "2026-07-16T07:00:00Z"
            )
        );
        std::fs::write(&events_path, &content).expect("shared event");

        let state_dir = temp.path().join("state");
        let work_items_path = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let initial = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(initial.projection_rebuilt);
        assert_eq!(
            initial.rebuild_trigger.map(|trigger| trigger.cause),
            Some(WorkEventsRebuildCause::ProjectionMissing)
        );

        let state = load_work_events_intake_state(&state_path);
        assert!(state.projection_is_current(SOURCE_CONTEXT_FINGERPRINT_VERSION));
        let current = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!current.projection_rebuilt);
        assert_eq!(
            current.rebuild_trigger, None,
            "incremental pass: {current:?}"
        );
        assert_eq!(current.sources_ingested, 0);
        assert!(
            current.sources_skipped >= 1,
            "fingerprint skip: {current:?}"
        );

        std::fs::write(&work_items_path, b"{\"work_items\":")
            .expect("syntactically corrupt projection");

        let recovered = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(
            recovered.projection_rebuilt,
            "projection parse failure must override current cache state: {recovered:?}"
        );
        assert_eq!(
            recovered
                .rebuild_trigger
                .as_ref()
                .map(|trigger| trigger.cause),
            Some(WorkEventsRebuildCause::ProjectionUnreadable)
        );
        assert_eq!(recovered.sources_ingested, 1);
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load recovered projection")
                .expect("recovered projection");
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-parse-recovery"));
    }

    #[test]
    fn valid_incompatible_projection_does_not_rebuild_or_advance_intake_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let events_path = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(events_path.parent().unwrap()).expect("work event dir");
        std::fs::write(
            &events_path,
            format!(
                "{}\n",
                event_line(
                    "evt-incompatible-source",
                    "work-incompatible-source",
                    "Incompatible source",
                    "2026-07-16T08:00:00Z"
                )
            ),
        )
        .expect("shared event");

        let state_dir = temp.path().join("state");
        let work_items_path = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let initial = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(initial.projection_rebuilt);

        let loaded =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load initial projection")
                .expect("initial projection");
        let mut incompatible = serde_json::to_value(&loaded).expect("projection json");
        incompatible["work_items"][0]["events"][0]
            .as_object_mut()
            .expect("Work event object")
            .insert(
                "future_schema_field".to_string(),
                serde_json::json!({ "preserve": true }),
            );
        let original_projection =
            serde_json::to_vec_pretty(&incompatible).expect("incompatible json");
        std::fs::write(&work_items_path, &original_projection)
            .expect("write incompatible projection");
        let original_state = intake_state_files(&state_path);
        let initial_source = std::fs::read_to_string(&events_path).expect("read initial source");
        std::fs::write(
            &events_path,
            format!(
                "{}{}\n",
                initial_source,
                event_line(
                    "evt-after-incompatible",
                    "work-after-incompatible",
                    "Must not advance",
                    "2026-07-16T09:00:00Z"
                )
            ),
        )
        .expect("advance shared event source");

        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);

        assert!(!summary.projection_rebuilt, "must fail closed: {summary:?}");
        assert_eq!(summary.sources_ingested, 0, "must fail closed: {summary:?}");
        assert_eq!(summary.events_applied, 0, "must fail closed: {summary:?}");
        assert_eq!(
            std::fs::read(&work_items_path).expect("read preserved projection"),
            original_projection
        );
        assert_eq!(intake_state_files(&state_path), original_state);
    }

    #[test]
    fn ingest_reprocesses_old_raw_fingerprint_state_without_inventing_source_container() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);

        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/cache-repair"])
            .current_dir(&repo));
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("mk .gwt/work");
        std::fs::write(
            repo.join(".gwt/work/events.jsonl"),
            format!(
                "{}\n",
                event_line(
                    "evt-cache-repair",
                    "work-cache-repair-dddd4444",
                    "cache repair",
                    "2026-06-03T10:00:00Z"
                )
            ),
        )
        .expect("write ref events");
        run(gwt_core::process::hidden_command("git")
            .args(["add", ".gwt/work/events.jsonl"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args(["commit", "-m", "cache repair events"])
            .current_dir(&repo));
        run(gwt_core::process::hidden_command("git")
            .args([
                "update-ref",
                "refs/remotes/origin/work/cache-repair",
                "HEAD",
            ])
            .current_dir(&repo));

        let refs = gwt_git::refs::list_origin_refs_with_commit(&repo).expect("origin refs");
        let (refname, commit) = refs
            .iter()
            .find(|(refname, _)| refname == "refs/remotes/origin/work/cache-repair")
            .expect("cache repair ref");
        let oid = gwt_git::blob::events_blob_oids_batch(
            &repo,
            std::slice::from_ref(commit),
            EVENTS_TREE_PATH,
        )
        .expect("blob oid")
        .pop()
        .flatten()
        .expect("events blob oid");
        let legacy_content = gwt_git::blob::read_blob(&repo, &oid).expect("blob content");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");

        ingest_work_events_content(&work_items_path, &legacy_content)
            .expect("legacy branch-less ingest");
        let legacy_projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load legacy")
                .expect("legacy projection");
        assert!(
            legacy_projection.work_items[0]
                .execution_containers
                .is_empty(),
            "legacy history has no explicit container"
        );

        let mut old_state = WorkEventsIntakeState::default();
        old_state.record(format!("{SOURCE_REF}{refname}"), oid);
        save_work_events_intake_state(&state_path, &old_state).expect("old state");

        let repaired = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(
            repaired.events_applied, 1,
            "old raw fingerprint cache must not skip history replay"
        );

        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load repaired")
                .expect("repaired projection");
        assert!(
            projection.work_items[0].execution_containers.is_empty(),
            "replaying legacy history must not infer reader-source ownership"
        );

        let second = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(second.events_applied, 0);
        assert_eq!(second.sources_ingested, 0);
    }

    #[test]
    fn source_fingerprint_invalidates_pre_deterministic_duplicate_cache_entries() {
        let container = WorkspaceExecutionContainerRef {
            branch: Some("feature/spec-3273".to_string()),
            worktree_path: Some("/repo/feature/spec-3273".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };
        let raw_fingerprint = content_fingerprint("event content");
        let container_fingerprint = serde_json::to_string(&container).unwrap();
        assert_eq!(
            source_fingerprint(&raw_fingerprint, Some(&container)),
            content_fingerprint(&format!(
                "{SOURCE_CONTEXT_FINGERPRINT_VERSION}\n{raw_fingerprint}\n{container_fingerprint}"
            )),
            "persisted source fingerprint format must stay byte-compatible"
        );
        let pre_deterministic_duplicate = content_fingerprint(&format!(
            "source-context-v2-global-order\n{raw_fingerprint}\n{container_fingerprint}"
        ));
        let pre_durable_rebuild = content_fingerprint(&format!(
            "source-context-v4-projection-rebuild\n{raw_fingerprint}\n{container_fingerprint}"
        ));
        let pre_complete_transaction = content_fingerprint(&format!(
            "source-context-v5-durable-chronological-rebuild\n{raw_fingerprint}\n{container_fingerprint}"
        ));

        assert_ne!(
            source_fingerprint(&raw_fingerprint, Some(&container)),
            pre_deterministic_duplicate,
            "the deterministic duplicate-fold upgrade must force one full-source re-ingest"
        );
        assert_ne!(
            source_fingerprint(&raw_fingerprint, Some(&container)),
            pre_durable_rebuild,
            "the durable chronological fold must invalidate the v4 projection once"
        );
        assert_ne!(
            source_fingerprint(&raw_fingerprint, Some(&container)),
            pre_complete_transaction,
            "the complete transaction boundary must invalidate the v5 projection once"
        );
        assert_ne!(
            source_fingerprint(&raw_fingerprint, None),
            raw_fingerprint,
            "container-less sources must also carry the fold semantics version"
        );
    }

    #[test]
    fn version_mismatch_rebuilds_polluted_projection_with_local_close_state() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, save_workspace_work_items_projection_to_path,
            WorkEvent, WorkEventKind, WorkItemsProjection, WorkspaceStatusCategory,
        };

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("work event dir");

        let t0 = "2026-07-15T07:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let t1 = "2026-07-15T07:01:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let done_at = "2026-07-15T08:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let polluted_at = "2026-07-15T09:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let repo_container = WorkspaceExecutionContainerRef {
            branch: Some("main".to_string()),
            worktree_path: Some(repo.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.id = "evt-owner".to_string();
        owner.title = Some("Owner work".to_string());
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut target = WorkEvent::new(WorkEventKind::Start, "work-target", t1);
        target.id = "evt-target".to_string();
        target.title = Some("Canonical target".to_string());
        target.agent_session_id = Some("session-target".to_string());
        target.execution_container = Some(repo_container.clone());
        std::fs::write(
            repo.join(".gwt/work/events.jsonl"),
            format!(
                "{}\n{}\n",
                serde_json::to_string(&owner).unwrap(),
                serde_json::to_string(&target).unwrap()
            ),
        )
        .expect("shared event log");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let close_path = temp.path().join("state/work-events-closed.jsonl");
        std::fs::create_dir_all(close_path.parent().unwrap()).expect("state dir");
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-target", done_at);
        done.id = "evt-done".to_string();
        done.status_category = Some(WorkspaceStatusCategory::Done);
        std::fs::write(
            &close_path,
            format!("{}\n", serde_json::to_string(&done).unwrap()),
        )
        .expect("close log");

        let mut polluted = WorkItemsProjection::empty(t0);
        polluted.apply_event(owner);
        polluted.apply_event(target);
        polluted.apply_event(done);
        let mut legacy = WorkEvent::new(WorkEventKind::Backfill, "work-eventless", t0);
        legacy.title = Some("Eventless legacy work".to_string());
        polluted.apply_event(legacy);
        polluted
            .work_items
            .iter_mut()
            .find(|item| item.id == "work-eventless")
            .unwrap()
            .events
            .clear();

        let owner_agent = polluted
            .work_items
            .iter()
            .find(|item| item.id == "work-owner")
            .unwrap()
            .agents[0]
            .clone();
        let target_item = polluted
            .work_items
            .iter_mut()
            .find(|item| item.id == "work-target")
            .unwrap();
        let mut stray = WorkEvent::new(WorkEventKind::Update, "work-target", polluted_at);
        stray.id = "evt-stray-old-fold".to_string();
        stray.title = Some("Foreign target".to_string());
        stray.status_category = Some(WorkspaceStatusCategory::Active);
        stray.agent_session_id = Some("session-owner".to_string());
        stray.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        target_item.title = "Foreign target".to_string();
        target_item.status_category = WorkspaceStatusCategory::Active;
        target_item.completed_at = None;
        target_item.updated_at = polluted_at;
        target_item.agents.push(owner_agent);
        target_item
            .execution_containers
            .push(stray.execution_container.clone().unwrap());
        target_item.events.push(stray);
        save_workspace_work_items_projection_to_path(&work_items_path, &polluted).unwrap();

        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(first.sources_ingested, 2);
        let rebuilt = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let target = rebuilt
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .unwrap();
        assert_eq!(target.title, "Canonical target");
        assert_eq!(target.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(target.completed_at, Some(done_at));
        assert!(target
            .agents
            .iter()
            .all(|agent| agent.session_id != "session-owner"));
        assert!(target
            .execution_containers
            .iter()
            .all(|container| container.branch.as_deref() != Some("feature/foreign")));
        assert!(rebuilt
            .work_items
            .iter()
            .any(|item| item.id == "work-eventless" && item.events.is_empty()));

        let second = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(second.events_applied, 0);
        assert_eq!(second.sources_ingested, 0);
    }

    #[test]
    fn ingest_folds_all_sources_globally_before_resolving_session_owner() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let owner_worktree = temp.path().join("owner-worktree");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);

        run(gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-b", "work/owner"])
            .arg(&owner_worktree)
            .current_dir(&repo));

        std::fs::create_dir_all(repo.join(".gwt/work")).expect("main work dir");
        std::fs::write(
            repo.join(".gwt/work/events.jsonl"),
            format!(
                "{}\n",
                session_event_line(SessionEventFixture {
                    id: "evt-stray",
                    work_id: "work-target",
                    kind: "update",
                    title: "Foreign title",
                    session_id: "session-owner",
                    branch: "feature/foreign",
                    worktree_path: &repo,
                    updated_at: "2026-07-15T09:00:00Z",
                })
            ),
        )
        .expect("write stray source");

        std::fs::create_dir_all(owner_worktree.join(".gwt/work")).expect("owner work dir");
        std::fs::write(
            owner_worktree.join(".gwt/work/events.jsonl"),
            [
                session_event_line(SessionEventFixture {
                    id: "evt-owner",
                    work_id: "work-owner",
                    kind: "start",
                    title: "Owner work",
                    session_id: "session-owner",
                    branch: "work/owner",
                    worktree_path: &owner_worktree,
                    updated_at: "2026-07-15T07:00:00Z",
                }),
                session_event_line(SessionEventFixture {
                    id: "evt-target",
                    work_id: "work-target",
                    kind: "start",
                    title: "Target work",
                    session_id: "session-target",
                    branch: "feature/spec-3273",
                    worktree_path: &repo,
                    updated_at: "2026-07-15T07:00:01Z",
                }),
            ]
            .join("\n"),
        )
        .expect("write canonical source");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let summary = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(summary.sources_ingested, 2);
        assert_eq!(summary.events_applied, 2, "stray event must be rejected");

        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("projection");
        let owner = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-owner")
            .expect("canonical owner must survive source ordering");
        assert!(owner
            .agents
            .iter()
            .any(|agent| agent.session_id == "session-owner"));

        let target = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .expect("target work");
        assert_eq!(target.title, "Target work");
        assert!(target
            .agents
            .iter()
            .all(|agent| agent.session_id != "session-owner"));
        assert!(target
            .execution_containers
            .iter()
            .all(|container| container.branch.as_deref() != Some("feature/foreign")));
    }

    #[test]
    fn missing_projection_rebuilds_from_machine_local_log_without_shared_sources() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, WorkEvent, WorkEventKind, WorkspaceStatusCategory,
        };

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("complete local source discovery");

        let state_dir = temp.path().join("state");
        let work_items_path = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let close_path = state_dir.join("work-events-closed.jsonl");
        std::fs::create_dir_all(&state_dir).expect("state dir");
        let done_at = "2026-07-15T09:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-close-only", done_at);
        done.status_category = Some(WorkspaceStatusCategory::Done);
        std::fs::write(
            &close_path,
            format!("{}\n", serde_json::to_string(&done).unwrap()),
        )
        .expect("close log");

        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(first.projection_rebuilt);
        assert_eq!(first.sources_ingested, 1);
        let projection = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .expect("close-only projection");
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-close-only")
            .expect("close-only Work");
        assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(item.completed_at, Some(done_at));

        let second = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!second.projection_rebuilt);
        assert_eq!(second.events_applied, 0);
    }

    #[test]
    fn rebuild_records_local_lifecycle_created_after_source_discovery() {
        use gwt_core::work_events_intake::{content_fingerprint, load_work_events_intake_state};
        use gwt_core::workspace_projection::{WorkEvent, WorkEventKind, WorkspaceStatusCategory};

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let events_path = repo.join(".gwt/work/events.jsonl");
        std::fs::create_dir_all(events_path.parent().unwrap()).unwrap();
        std::fs::write(
            &events_path,
            format!(
                "{}\n",
                event_line(
                    "evt-start",
                    "work-racing-close",
                    "Racing close",
                    "2026-07-15T07:00:00Z"
                )
            ),
        )
        .unwrap();

        let state_dir = temp.path().join("state");
        let works = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let close_path = state_dir.join("work-events-closed.jsonl");
        let close_for_callback = close_path.clone();
        let mut done = WorkEvent::new(
            WorkEventKind::Done,
            "work-racing-close",
            "2026-07-15T08:00:00Z"
                .parse::<gwt_core::timestamp::UtcTimestamp>()
                .unwrap(),
        );
        done.status_category = Some(WorkspaceStatusCategory::Done);
        let close_content = format!("{}\n", serde_json::to_string(&done).unwrap());
        let callback_content = close_content.clone();

        let first = ingest_project_work_events_paths_with_before_intake(
            &repo,
            &works,
            &state_path,
            move || {
                std::fs::create_dir_all(close_for_callback.parent().unwrap()).unwrap();
                std::fs::write(close_for_callback, callback_content).unwrap();
            },
        );
        assert!(first.projection_rebuilt);
        assert_eq!(first.sources_ingested, 2);

        let key = format!("{SOURCE_LOCAL_LIFECYCLE}{}", close_path.display());
        let state = load_work_events_intake_state(&state_path);
        assert!(state.is_current(&key, &content_fingerprint(&close_content)));

        let second = ingest_project_work_events_paths(&repo, &works, &state_path);
        assert_eq!(second.sources_ingested, 0);
        assert_eq!(second.events_applied, 0);
    }

    #[test]
    fn detached_source_rebuild_clears_old_portable_binding() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, save_workspace_work_items_projection_to_path,
        };

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        run(gwt_core::process::hidden_command("git")
            .args(["checkout", "--detach", "HEAD"])
            .current_dir(&repo));
        let events_path = repo.join(".gwt/work/events.jsonl");
        std::fs::create_dir_all(events_path.parent().unwrap()).expect("work event dir");
        let portable = serde_json::json!({
            "id": "evt-branched",
            "work_item_id": "work-branched",
            "kind": "start",
            "execution_container": {"branch": "work/target", "worktree_path": "."},
            "updated_at": "2026-07-15T07:00:00Z"
        });
        let content = format!(
            "{}\n{portable}\n",
            event_line(
                "evt-detached",
                "work-detached",
                "Detached source",
                "2026-07-15T07:00:00Z"
            )
        );
        std::fs::write(&events_path, &content).expect("detached events");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let key = format!("{SOURCE_WORKTREE}{}", events_path.display());
        let mut stale_state = WorkEventsIntakeState::default();
        stale_state.record(
            key,
            source_fingerprint(&content_fingerprint(&content), None),
        );
        save_work_events_intake_state(&state_path, &stale_state).expect("stale state");

        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(first.projection_rebuilt);
        assert_eq!(first.sources_ingested, 1);
        assert_eq!(first.events_applied, 2);

        // The old decoder assigned a branch-bearing marker to this detached
        // checkout and cached the result even though the source had no branch.
        let mut polluted = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let item = polluted
            .work_items
            .iter_mut()
            .find(|item| item.id == "work-branched")
            .unwrap();
        item.execution_containers[0].worktree_path = Some(repo.clone());
        item.events[0]
            .execution_container
            .as_mut()
            .unwrap()
            .worktree_path = Some(repo.clone());
        save_workspace_work_items_projection_to_path(&work_items_path, &polluted).unwrap();
        let mut state = WorkEventsIntakeStore::open(&state_path);
        state.record_projection_version("source-context-v11-source-relative-event-containers");
        state.save().unwrap();

        let repaired = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(repaired.projection_rebuilt);
        let rebuilt = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let item = rebuilt
            .work_items
            .iter()
            .find(|item| item.id == "work-branched")
            .unwrap();
        assert_eq!(
            item.execution_containers[0].branch.as_deref(),
            Some("work/target")
        );
        assert_eq!(item.execution_containers[0].worktree_path, None);
        assert_eq!(std::fs::read_to_string(&events_path).unwrap(), content);

        let second = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(!second.projection_rebuilt);
        assert_eq!(second.sources_ingested, 0);
        assert_eq!(second.events_applied, 0);
        assert_eq!(second.sources_skipped, 1);
    }

    #[test]
    fn appended_local_lifecycle_event_recovers_when_projection_save_was_missed() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, WorkEvent, WorkEventKind, WorkspaceStatusCategory,
        };

        let _tracing =
            tracing::subscriber::set_default(tracing_subscriber::fmt().with_test_writer().finish());
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let events_path = repo.join(".gwt/work/events.jsonl");
        std::fs::create_dir_all(events_path.parent().unwrap()).expect("work event dir");
        std::fs::write(
            &events_path,
            format!(
                "{}\n",
                event_line(
                    "evt-start-durable",
                    "work-durable-recovery",
                    "Durable recovery",
                    "2026-07-15T07:00:00Z"
                )
            ),
        )
        .expect("shared event");

        let state_dir = temp.path().join("state");
        let work_items_path = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let close_path = state_dir.join("work-events-closed.jsonl");
        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(first.projection_rebuilt, "initial rebuild: {first:?}");

        let done_at = "2026-07-15T09:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-durable-recovery", done_at);
        done.id = "evt-done-durable".to_string();
        done.status_category = Some(WorkspaceStatusCategory::Done);
        std::fs::write(
            &close_path,
            format!("{}\n", serde_json::to_string(&done).unwrap()),
        )
        .expect("durable event appended without projection save");

        let recovered = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(recovered.events_applied, 1);
        let projection = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-durable-recovery")
            .unwrap();
        assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(item.completed_at, Some(done_at));

        let current = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(current.events_applied, 0);
        assert_eq!(current.sources_ingested, 0);
    }

    /// A cached local log may gain a durable close after discovery and before intake.
    #[test]
    fn issue_5335_shared_source_intake_recovers_local_close_appended_after_discovery() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, WorkEvent, WorkEventKind, WorkspaceStatusCategory,
        };

        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        write_shard(&repo, "evt-local-race-start", "work-local-race");
        let works = temp.path().join("state/works.json");
        let state = works.with_file_name("work-events-intake.json");
        let ledger = works.with_file_name("work-events-closed.jsonl");
        std::fs::create_dir_all(works.parent().unwrap()).unwrap();
        std::fs::write(&ledger, "").unwrap();
        assert!(ingest_project_work_events_paths(&repo, &works, &state).projection_rebuilt);
        let local_key = format!("{SOURCE_LOCAL_LIFECYCLE}{}", ledger.display());
        assert!(
            load_work_events_intake_state(&state).is_current(&local_key, &content_fingerprint(""))
        );
        assert_eq!(
            ingest_project_work_events_paths(&repo, &works, &state).sources_ingested,
            0
        );

        write_shard(&repo, "evt-new-shared-source", "work-new-shared-source");
        let done_at = "2026-09-15T02:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-local-race", done_at);
        done.status_category = Some(WorkspaceStatusCategory::Done);
        let summary =
            ingest_project_work_events_paths_with_before_intake(&repo, &works, &state, || {
                std::fs::write(
                    &ledger,
                    format!("{}\n", serde_json::to_string(&done).unwrap()),
                )
                .expect("append durable close without saving the projection");
            });
        assert!(
            !summary.projection_rebuilt,
            "incremental intake: {summary:?}"
        );
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-new-shared-source"));
        let closed = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-local-race")
            .unwrap();
        assert_eq!(closed.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(closed.completed_at, Some(done_at));
    }

    #[test]
    fn rebuild_reloads_local_shared_source_after_discovery_before_taking_lock() {
        use gwt_core::workspace_projection::{
            load_workspace_work_items_from_path, record_workspace_work_event_paths, WorkEvent,
            WorkEventKind, WorkspaceStatusCategory,
        };

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        let events_path = repo.join(".gwt/work/events.jsonl");
        std::fs::create_dir_all(events_path.parent().unwrap()).expect("work event dir");
        std::fs::write(
            &events_path,
            format!(
                "{}\n",
                event_line(
                    "evt-before-discovery",
                    "work-rebuild-race",
                    "Before discovery",
                    "2026-07-15T07:00:00Z"
                )
            ),
        )
        .unwrap();

        let state_dir = temp.path().join("state");
        let work_items_path = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let writer_at = "2026-07-15T08:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        let summary = ingest_project_work_events_paths_with_before_intake(
            &repo,
            &work_items_path,
            &state_path,
            || {
                let mut writer =
                    WorkEvent::new(WorkEventKind::Update, "work-rebuild-race", writer_at);
                writer.id = "evt-writer-before-lock".to_string();
                writer.title = Some("Writer survived rebuild".to_string());
                writer.status_category = Some(WorkspaceStatusCategory::Active);
                record_workspace_work_event_paths(&work_items_path, &events_path, writer).unwrap();
            },
        );

        assert!(summary.projection_rebuilt);
        let projection = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-rebuild-race")
            .unwrap();
        assert_eq!(item.title, "Writer survived rebuild");
        assert!(item
            .events
            .iter()
            .any(|event| event.id == "evt-writer-before-lock"));

        let current = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert_eq!(current.sources_ingested, 0);
        assert_eq!(current.events_applied, 0);
        assert!(current.sources_skipped >= 1);
    }

    #[test]
    fn rebuild_discovers_bucketed_shard_created_after_initial_scan() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);

        let legacy_path = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(legacy_path.parent().unwrap()).expect("work dir");
        std::fs::write(
            &legacy_path,
            format!(
                "{}\n",
                event_line(
                    "evt-before-new-shard",
                    "work-shard-race-before",
                    "Before shard race",
                    "2026-08-13T02:00:00Z"
                )
            ),
        )
        .expect("legacy event");

        let raced_event = event_line(
            "evt-created-before-lock",
            "work-shard-race-after",
            "Shard created before lock",
            "2026-08-13T02:01:00Z",
        );
        let hash = format!("{:x}", sha2::Sha256::digest(b"evt-created-before-lock"));
        let raced_path = repo
            .join(EVENTS_TREE_DIR)
            .join(&hash[..2])
            .join(format!("{hash}.jsonl"));
        let raced_path_for_callback = raced_path.clone();
        let raced_content = format!("{raced_event}\n");

        let work_items_path = temp.path().join("state/works.json");
        let state_path = temp.path().join("state/work-events-intake.json");
        let summary = ingest_project_work_events_paths_with_before_intake(
            &repo,
            &work_items_path,
            &state_path,
            move || {
                std::fs::create_dir_all(raced_path_for_callback.parent().unwrap())
                    .expect("bucket dir");
                std::fs::write(raced_path_for_callback, raced_content).expect("raced shard");
            },
        );

        assert!(summary.projection_rebuilt, "initial rebuild: {summary:?}");
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load")
                .expect("projection");
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-shard-race-after"));
        let state = load_work_events_intake_state(&state_path);
        let raced_filename = raced_path.file_name().unwrap().to_string_lossy();
        assert!(
            state.sources.keys().any(|key| {
                key.starts_with(SOURCE_WORKTREE) && key.ends_with(raced_filename.as_ref())
            }),
            "raced shard fingerprint must be durable"
        );
    }

    #[test]
    fn version_rebuild_replaces_stale_source_state_so_restored_source_is_ingested() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let restored_worktree = temp.path().join("restored-worktree");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);

        let main_events = repo.join(".gwt/work/events.jsonl");
        std::fs::create_dir_all(main_events.parent().unwrap()).expect("main event dir");
        std::fs::write(
            &main_events,
            format!(
                "{}\n",
                event_line(
                    "evt-main-rebuild",
                    "work-main-rebuild",
                    "Main rebuild source",
                    "2026-07-15T07:00:00Z"
                )
            ),
        )
        .unwrap();

        let restored_content = format!(
            "{}\n",
            event_line(
                "evt-restored-source",
                "work-restored-source",
                "Restored source",
                "2026-07-15T08:00:00Z"
            )
        );
        let restored_events = restored_worktree.join(EVENTS_TREE_PATH);
        let restored_key = format!("{SOURCE_WORKTREE}{}", restored_events.display());
        let restored_container = WorkspaceExecutionContainerRef {
            branch: Some("work/restored-source".to_string()),
            worktree_path: Some(restored_worktree.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };
        let restored_fingerprint = source_fingerprint(
            &content_fingerprint(&restored_content),
            Some(&restored_container),
        );

        let state_dir = temp.path().join("state");
        let work_items_path = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let mut stale = WorkEventsIntakeState::default();
        stale.record(restored_key.clone(), restored_fingerprint);
        stale.record_projection_version("source-context-v5-durable-chronological-rebuild");
        save_work_events_intake_state(&state_path, &stale).unwrap();

        let rebuilt = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(rebuilt.projection_rebuilt);
        let rebuilt_state = load_work_events_intake_state(&state_path);
        assert!(
            !rebuilt_state.sources.contains_key(&restored_key),
            "a source not folded by rebuild must not retain its old current fingerprint"
        );

        run(gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-b", "work/restored-source"])
            .arg(&restored_worktree)
            .current_dir(&repo));
        std::fs::create_dir_all(restored_events.parent().unwrap()).unwrap();
        std::fs::write(&restored_events, restored_content).unwrap();

        let restored = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(
            !restored.projection_rebuilt,
            "immutable source addition is incremental: {restored:?}"
        );
        assert_eq!(restored.sources_ingested, 1);
        assert_eq!(restored.events_applied, 1);
        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .unwrap()
                .unwrap();
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-restored-source"));
    }

    #[test]
    fn version_rebuild_defers_when_one_discovered_source_is_unreadable() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let side_worktree = temp.path().join("side-worktree");
        std::fs::create_dir_all(&repo).expect("repo dir");
        init_repo(&repo);
        run(gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-b", "work/unreadable-source"])
            .arg(&side_worktree)
            .current_dir(&repo));

        let main_events = repo.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(main_events.parent().unwrap()).expect("main event dir");
        std::fs::write(
            &main_events,
            format!(
                "{}\n",
                event_line(
                    "evt-readable-source",
                    "work-readable-source",
                    "Readable source",
                    "2026-07-15T07:00:00Z"
                )
            ),
        )
        .expect("main event");

        let unreadable_events = side_worktree.join(EVENTS_TREE_PATH);
        std::fs::create_dir_all(unreadable_events.parent().unwrap()).expect("side event dir");
        std::fs::write(
            &unreadable_events,
            format!(
                "{}\n",
                event_line(
                    "evt-unreadable-source",
                    "work-unreadable-source",
                    "Unreadable source",
                    "2026-07-15T08:00:00Z"
                )
            ),
        )
        .expect("side event");

        let state_dir = temp.path().join("state");
        let work_items_path = state_dir.join("works.json");
        let state_path = state_dir.join("work-events-intake.json");
        let first = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(first.projection_rebuilt);

        let mut stale = load_work_events_intake_state(&state_path);
        stale.record_projection_version("source-context-v5-durable-chronological-rebuild");
        save_work_events_intake_state(&state_path, &stale).expect("stale state");

        std::fs::remove_file(&unreadable_events).expect("remove side event");
        std::fs::create_dir(&unreadable_events).expect("make side source unreadable");

        let deferred = ingest_project_work_events_paths(&repo, &work_items_path, &state_path);
        assert!(
            !deferred.projection_rebuilt,
            "a partial source set must not replace the existing projection"
        );

        let projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load projection")
                .expect("projection");
        let unreadable = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-unreadable-source")
            .expect("unreadable source Work must survive deferred rebuild");
        assert!(unreadable
            .events
            .iter()
            .any(|event| event.id == "evt-unreadable-source"));
        assert!(
            !load_work_events_intake_state(&state_path)
                .projection_is_current(SOURCE_CONTEXT_FINGERPRINT_VERSION),
            "the incomplete rebuild must remain pending for a later retry"
        );
    }
}
