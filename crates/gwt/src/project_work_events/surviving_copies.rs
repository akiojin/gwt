//! Sources a worktree no longer holds, and the proof that their events live on.
//!
//! Issue #8631: a removed or recreated worktree used to force a full rebuild,
//! although almost everything it held is also in the branches and worktrees
//! that remain. Work event shards are immutable and named after their event
//! id, so another shard with the same name and size is the same event. When
//! every lost source has such a copy, dropping the worktree from the ledger
//! removes no event from the history and the pass stays incremental. The fold
//! keeps the checkout those events were read from until the next rebuild, as
//! it already did between the removal and the next pass.
//!
//! What a worktree held is read from its sidecar, and only while the sidecar
//! names the very snapshot the ledger folded. Anything short of that answers
//! "unknown", and the caller rebuilds.

use super::{
    shard_snapshot_path, source_fingerprint_in_context, LocalGroupScan, ShardBucketSnapshotFile,
    ShardBucketSnapshots, WorkEventsIntakeStore, EVENTS_TREE_DIR, EVENTS_TREE_PATH,
    SHARD_BUCKET_SNAPSHOT_VERSION, SOURCE_REF,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

/// Worktrees and refs asked for copies, the ones holding the most sources
/// first: they branched last, so they contain what the others contain.
const WITNESSES: usize = 4;

/// File name of the legacy log beside the shards, the one mutable source.
const LEGACY_LOG: &str = "events.jsonl";

const METADATA_PREFIX: &str = "immutable-metadata-v1:";

/// The size in an `immutable-metadata-v1:<size>:<mtime>` fingerprint.
fn metadata_size(fingerprint: &str) -> Option<u64> {
    let (size, _) = fingerprint.strip_prefix(METADATA_PREFIX)?.split_once(':')?;
    size.parse().ok()
}

fn file_name(source: &str) -> &str {
    source.rsplit(['/', '\\']).next().unwrap_or(source)
}

/// File name to size.
type SourceSizes = HashMap<String, u64>;

/// Looks for copies of lost sources in the worktrees and origin refs that
/// remain. Nothing is read before the first loss of a pass.
pub(super) struct SurvivingCopies<'a> {
    project_root: &'a Path,
    sidecars: &'a Path,
    /// Groups of the worktrees that are present.
    present: Vec<String>,
    worktrees: Option<WorktreeCopies>,
    /// Commits of the largest origin refs.
    refs: Option<Vec<String>>,
}

/// Copies per worktree group.
#[derive(Default)]
struct WorktreeCopies {
    /// Everything the largest worktrees hold.
    largest: Vec<(String, SourceSizes)>,
    /// The legacy log's size in every worktree: each one keeps the version its
    /// branch last merged.
    legacy: Vec<(String, u64)>,
}

impl<'a> SurvivingCopies<'a> {
    pub(super) fn new(project_root: &'a Path, sidecars: &'a Path, present: Vec<String>) -> Self {
        Self {
            project_root,
            sidecars,
            present,
            worktrees: None,
            refs: None,
        }
    }

    /// The metadata fingerprint of every source `group` held when the ledger
    /// folded it, by file name.
    fn folded(
        &self,
        store: &WorkEventsIntakeStore,
        group: &str,
    ) -> Option<HashMap<String, String>> {
        let folded = store.group(group)?;
        let bytes = std::fs::read(shard_snapshot_path(self.sidecars, group)).ok()?;
        let file: ShardBucketSnapshotFile<String> = serde_json::from_slice(&bytes).ok()?;
        let record = file.group?;
        if file.version != SHARD_BUCKET_SNAPSHOT_VERSION
            || folded.snapshot.as_ref() != Some(&record.snapshot)
        {
            return None;
        }
        let held = file
            .buckets
            .into_values()
            .flat_map(|bucket| bucket.shards)
            .map(|(name, len, modified)| (name, format!("{METADATA_PREFIX}{len}:{modified}")))
            .chain(
                record
                    .legacy
                    .map(|metadata| (LEGACY_LOG.to_string(), metadata)),
            )
            .collect::<HashMap<_, _>>();
        // Shards outside the buckets are counted by the record, not listed.
        (held.len() == record.source_count && held.len() == folded.sources).then_some(held)
    }

    /// Whether every source of the removed worktree `group` survives.
    pub(super) fn cover_removed_worktree(
        &mut self,
        store: &WorkEventsIntakeStore,
        group: &str,
    ) -> bool {
        self.folded(store, group)
            .and_then(|held| {
                held.into_iter()
                    .map(|(name, metadata)| Some((name, metadata_size(&metadata)?)))
                    .collect::<Option<SourceSizes>>()
            })
            .is_some_and(|lost| self.cover(store, group, lost))
    }

    /// Settle a present worktree whose held sources changed or disappeared,
    /// the way one recreated at the same path looks: every file has a new
    /// mtime. When each held source is still there under its name and size, or
    /// survives elsewhere, the ledger moves to the new fingerprints and the
    /// keys that still have to be folded are returned. Must run before the new
    /// scan replaces the sidecar.
    pub(super) fn settle_changed_worktree(
        &mut self,
        store: &mut WorkEventsIntakeStore,
        group: &LocalGroupScan,
        discovered: &BTreeMap<String, String>,
    ) -> Option<HashSet<String>> {
        let mut held = self.folded(store, &group.name)?;
        // The checkout must resolve events as it did when it was folded: on
        // another branch the same sources can mean another Work container.
        let same_context = store
            .group_sources(&group.name)
            .and_then(BTreeMap::first_key_value)
            .is_some_and(|(key, fingerprint)| {
                held.get(file_name(key)).is_some_and(|metadata| {
                    source_fingerprint_in_context(metadata, &group.context) == *fingerprint
                })
            });
        store.evict_clean_group_sources(&group.name);
        if !same_context {
            return None;
        }
        let mut kept = BTreeMap::new();
        let mut additions = HashSet::new();
        let mut lost = SourceSizes::new();
        for (source, key) in &group.sources {
            let name = file_name(key);
            let Some(previous) = held.remove(name) else {
                additions.insert(key.clone());
                continue;
            };
            let size = metadata_size(&previous)?;
            if metadata_size(&source.metadata)? == size {
                kept.insert(key.clone(), discovered.get(key)?.clone());
            } else if name == LEGACY_LOG {
                lost.insert(name.to_string(), size);
                additions.insert(key.clone());
            } else {
                // A shard is immutable: another size is not the same event.
                return None;
            }
        }
        for (name, metadata) in held {
            lost.insert(name, metadata_size(&metadata)?);
        }
        if !self.cover(store, &group.name, lost) {
            return None;
        }
        store.set_group(&group.name, None, kept);
        // The group no longer vouches for what it held before.
        if let Some(copies) = self.worktrees.as_mut() {
            copies.largest.retain(|(holder, _)| *holder != group.name);
            copies.legacy.retain(|(holder, _)| *holder != group.name);
        }
        Some(additions)
    }

    fn cover(&mut self, store: &WorkEventsIntakeStore, group: &str, mut lost: SourceSizes) -> bool {
        let sources = lost.len();
        if !lost.is_empty() {
            let copies = self.worktree_copies(store);
            lost.retain(|name, size| {
                let in_largest = copies
                    .largest
                    .iter()
                    .any(|(holder, held)| holder != group && held.get(name) == Some(size));
                let in_legacy = name == LEGACY_LOG
                    && copies
                        .legacy
                        .iter()
                        .any(|(holder, held)| holder != group && held == size);
                !in_largest && !in_legacy
            });
        }
        let asked_refs = lost.len();
        if !lost.is_empty() {
            self.discard_copies_in_refs(store, &mut lost);
        }
        tracing::info!(
            group,
            sources,
            asked_refs,
            missing = lost.len(),
            "work events ingest: lost worktree sources checked against surviving copies"
        );
        lost.is_empty()
    }

    fn worktree_copies(&mut self, store: &WorkEventsIntakeStore) -> &WorktreeCopies {
        if self.worktrees.is_none() {
            let mut copies = WorktreeCopies::default();
            let mut by_count = Vec::new();
            for group in &self.present {
                let Some(folded) = store.group(group).filter(|folded| folded.sources > 0) else {
                    continue;
                };
                by_count.push((folded.sources, group));
                let mut sidecar = ShardBucketSnapshots {
                    path: Some(shard_snapshot_path(self.sidecars, group)),
                    ..ShardBucketSnapshots::default()
                };
                if let Some(size) = sidecar
                    .group_record()
                    .filter(|record| folded.snapshot.as_ref() == Some(&record.snapshot))
                    .and_then(|record| metadata_size(record.legacy.as_deref()?))
                {
                    copies.legacy.push((group.clone(), size));
                }
            }
            by_count.sort_by(|left, right| right.cmp(left));
            copies.largest = by_count
                .into_iter()
                .filter_map(|(_, group)| {
                    let sizes = self
                        .folded(store, group)?
                        .into_iter()
                        .filter_map(|(name, metadata)| Some((name, metadata_size(&metadata)?)))
                        .collect();
                    Some((group.clone(), sizes))
                })
                .take(WITNESSES)
                .collect();
            self.worktrees = Some(copies);
        }
        self.worktrees.as_ref().expect("filled above")
    }

    /// Drop from `lost` what the largest origin refs hold. Their trees name
    /// every source, and only the blobs of the remaining names are read.
    fn discard_copies_in_refs(&mut self, store: &WorkEventsIntakeStore, lost: &mut SourceSizes) {
        let commits = self.refs.get_or_insert_with(|| {
            let mut refs = gwt_git::refs::list_origin_refs_with_commit(self.project_root)
                .unwrap_or_default()
                .into_iter()
                .map(|(refname, commit)| {
                    let held = store
                        .group(&format!("{SOURCE_REF}{refname}"))
                        .map_or(0, |group| group.sources);
                    (held, refname, commit)
                })
                .collect::<Vec<_>>();
            refs.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
            refs.truncate(WITNESSES);
            refs.into_iter().map(|(_, _, commit)| commit).collect()
        });
        let blobs = gwt_git::blob::work_event_blobs_batch(
            self.project_root,
            commits,
            EVENTS_TREE_PATH,
            EVENTS_TREE_DIR,
            |refs| {
                refs.iter()
                    .flatten()
                    .filter(|descriptor| lost.contains_key(file_name(&descriptor.path)))
                    .map(|descriptor| descriptor.oid.clone())
                    .collect()
            },
        );
        match blobs {
            Ok(refs) => {
                for blob in refs.iter().flatten() {
                    let name = file_name(&blob.path);
                    let size = blob.content.as_ref().map(|content| content.len() as u64);
                    if size.is_some() && lost.get(name).copied() == size {
                        lost.remove(name);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, "work events ingest: surviving refs could not be read");
            }
        }
    }
}
