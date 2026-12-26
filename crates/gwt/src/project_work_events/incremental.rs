//! Discovery for the Work history that takes in only what was added
//! (Issue #8150, the `work-history-intake` spec).
//!
//! A source is one worktree, one origin ref, or the store of the events that
//! recovery moved out of the worktrees. Only sources whose revision
//! moved are looked into, and only content nobody read before is read.

#[cfg(test)]
#[path = "incremental_tests.rs"]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
    time::UNIX_EPOCH,
};

use gwt_core::{
    work_history::{works_need_recovery, EntryId, EntrySet, SourcePlace, WorkHistory},
    GwtError,
};
use gwt_git::blob::{WorkEventBlobContents, WorkEventTrees};

use super::{
    group_snapshot, is_ignorable_work_event_store_entry, is_work_event_bucket_name,
    scan_recovered_events, shard_snapshot_path, validate_work_event_shard,
    work_event_shard_path_hash, workspace_state_load_error, worktree_group_name,
    worktree_group_scans, LocalGroupScan, VerifiedGroupLookup, WorkEventsIngestSummary,
    WorkEventsRebuildCause, WorkEventsSourceKind, EVENTS_TREE_DIR, EVENTS_TREE_PATH,
    SOURCE_CONTEXT_FINGERPRINT_VERSION, SOURCE_RECOVERED, SOURCE_REF, SOURCE_WORKTREE,
};
use crate::worktree_inventory::WorktreeEntry;

/// Git reads one failing batch of refs may be split into.
const REF_BATCH_SPLITS: usize = 48;

pub(super) enum Outcome {
    Done(WorkEventsIngestSummary),
    /// The Works must be recovered from complete sources first (FR-016).
    NeedsRecovery,
}

/// One pass. An error leaves everything as it was for the next one.
pub(super) fn ingest(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    inventory: Option<&[WorktreeEntry]>,
) -> gwt_core::Result<Outcome> {
    let mut phases =
        crate::perf::global::RoutePhaseClock::start(crate::perf::PerfRoute::WorkEventsIngest);
    let _projection_io =
        crate::perf::ProjectionIoPhases::for_route(crate::perf::PerfRoute::WorkEventsIngest);
    let unreadable =
        |error| GwtError::WorkspaceStateLoad(workspace_state_load_error(project_root, error));
    let mut summary = WorkEventsIngestSummary::default();
    // Current and Works form one startup admission boundary: a Current that
    // cannot be read must not be followed by an empty Work.
    gwt_core::workspace_projection::load_workspace_projection_from_path(
        &work_items_path.with_file_name("current.json"),
    )
    .map_err(unreadable)?;
    let close_log = work_items_path.with_file_name("work-events-closed.jsonl");
    if works_need_recovery(work_items_path, &close_log).map_err(unreadable)? {
        return Ok(Outcome::NeedsRecovery);
    }
    let Some(mut history) = WorkHistory::open(work_items_path)? else {
        tracing::debug!("work history: another process is taking it in");
        return Ok(Outcome::Done(summary));
    };
    history.observe_complete_engine(complete_engine_state(state_path));
    phases.mark("state_load");

    let listed;
    let entries = match inventory {
        Some(entries) => Some(entries),
        None => match crate::worktree_inventory::enumerate_worktrees(project_root, None) {
            Ok(entries) => {
                listed = entries;
                Some(listed.as_slice())
            }
            Err(error) => {
                tracing::warn!(%error, "work history: worktree enumeration failed");
                None
            }
        },
    };
    phases.mark("worktree_list");
    if let Some(entries) = entries {
        take_in_worktrees(&mut history, entries, &mut summary)?;
    }
    take_in_recovered(&mut history, project_root, &mut summary)?;
    phases.mark("worktree_scan");
    match gwt_git::refs::list_origin_refs_with_commit(project_root) {
        Ok(refs) => take_in_refs(&mut history, project_root, &refs, &mut summary)?,
        Err(error) => tracing::warn!(%error, "work history: origin ref discovery failed"),
    }
    phases.mark("ref_read");

    let report = history.publish(Some(&close_log), SOURCE_CONTEXT_FINGERPRINT_VERSION)?;
    phases.mark("intake");
    summary.events_applied = report.applied;
    summary.projection_rebuilt = report.rebuilt && report.applied > 0;
    if report.rebuilt {
        summary.note_rebuild_trigger(WorkEventsRebuildCause::ProjectionVersion, None);
    }
    summary.sources_rederived = summary.sources_ingested;
    summary.state_sources = report.sources;
    summary.state_bytes = report.bytes;
    summary.state_bytes_written = report.bytes_written;
    Ok(Outcome::Done(summary))
}

/// Which write of the complete engine's own state is on disk.
fn complete_engine_state(state_path: &Path) -> String {
    [
        state_path.with_extension("").join("index.json"),
        state_path.to_path_buf(),
    ]
    .map(|path| {
        std::fs::metadata(path).map_or_else(
            |_| String::from("-"),
            |metadata| {
                let modified = metadata
                    .modified()
                    .ok()
                    .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                    .unwrap_or_default();
                format!("{}:{}", metadata.len(), modified.as_nanos())
            },
        )
    })
    .join(" ")
}

fn take_in_worktrees(
    history: &mut WorkHistory,
    entries: &[WorktreeEntry],
    summary: &mut WorkEventsIngestSummary,
) -> gwt_core::Result<()> {
    let scans_dir = history.dir().join("worktree-scans");
    let folded = history
        .revisions()
        .filter(|(name, _)| name.starts_with(SOURCE_WORKTREE))
        .map(|(name, revision)| (name.to_owned(), revision.to_owned()))
        .collect::<HashMap<_, _>>();
    let lookup = std::cell::Cell::new(Some(VerifiedGroupLookup::Intake(&folded)));
    let mut vanished = folded.keys().cloned().collect::<HashSet<_>>();
    for entry in entries {
        let name = worktree_group_name(entry);
        let place = SourcePlace {
            branch: entry.branch.clone(),
            root: Some(entry.path.clone()),
        };
        let scanned =
            worktree_group_scans(std::slice::from_ref(entry), Some(&scans_dir), Some(&lookup))
                .next()
                .transpose();
        let group = match scanned {
            Ok(Some(group)) => group,
            // No event store: whatever this worktree held is gone.
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, "work history: worktree event source discovery failed");
                vanished.remove(&name);
                continue;
            }
        };
        vanished.remove(&name);
        if history.is_current(&name, &group.snapshot, &place) {
            summary.sources_skipped += 1;
            continue;
        }
        if group.verified_snapshot {
            history.relocate_source(&name, place);
            continue;
        }
        match held_by_worktree(history, &group) {
            Ok(held) => {
                summary.sources_ingested += 1;
                history.set_source(&name, &group.snapshot, place, held);
            }
            // The scan is kept as it was, so the next pass looks again.
            Err(Unread::Source(error)) => {
                tracing::warn!(%error, source = %name, "work history: worktree event read failed");
            }
            Err(Unread::History(error)) => return Err(error),
        }
    }
    for name in vanished {
        history.remove_source(&name);
        let _ = std::fs::remove_file(shard_snapshot_path(&scans_dir, &name));
    }
    Ok(())
}

/// Issue #8302: an event that was moved before any pass read it is nowhere
/// else.
fn take_in_recovered(
    history: &mut WorkHistory,
    project_root: &Path,
    summary: &mut WorkEventsIngestSummary,
) -> gwt_core::Result<()> {
    let scans_dir = history.dir().join("worktree-scans");
    let folded = history
        .revisions()
        .filter(|(name, _)| *name == SOURCE_RECOVERED)
        .map(|(name, revision)| (name.to_owned(), revision.to_owned()))
        .collect::<HashMap<_, _>>();
    let lookup = std::cell::Cell::new(Some(VerifiedGroupLookup::Intake(&folded)));
    let store = gwt_core::paths::gwt_recovered_work_events_dir_for_repo_path(project_root);
    let group = match scan_recovered_events(store, &scans_dir, &lookup) {
        Ok(Some(group)) => group,
        Ok(None) => return Ok(()),
        Err(error) => {
            tracing::warn!(%error, "work history: recovered event discovery failed");
            return Ok(());
        }
    };
    let place = SourcePlace::default();
    if group.verified_snapshot || history.is_current(SOURCE_RECOVERED, &group.snapshot, &place) {
        summary.sources_skipped += 1;
        return Ok(());
    }
    match held_by_worktree(history, &group) {
        Ok(held) => {
            summary.sources_ingested += 1;
            history.set_source(SOURCE_RECOVERED, &group.snapshot, place, held);
        }
        // The scan is kept as it was, so the next pass looks again.
        Err(Unread::Source(error)) => {
            tracing::warn!(%error, "work history: recovered event read failed");
        }
        Err(Unread::History(error)) => return Err(error),
    }
    Ok(())
}

enum Unread {
    /// This source could not be read right now.
    Source(GwtError),
    History(GwtError),
}

fn held_by_worktree(history: &mut WorkHistory, group: &LocalGroupScan) -> Result<EntrySet, Unread> {
    let mut held = EntrySet::default();
    for (source, _) in &group.sources {
        let is_shard = matches!(source.kind, WorkEventsSourceKind::Shard);
        if is_shard {
            if let Some(id) = known_shard(history, &source.events_path, &source.metadata)
                .map_err(Unread::History)?
            {
                held.insert(id);
                continue;
            }
        }
        let bytes =
            std::fs::read(&source.events_path).map_err(|error| Unread::Source(error.into()))?;
        if is_shard && validate_work_event_shard(&source.events_path, &bytes).is_ok() {
            let known = std::str::from_utf8(&bytes)
                .ok()
                .map(|line| history.add_shard(line))
                .transpose()
                .map_err(Unread::History)?;
            if let Some(id) = known.flatten() {
                held.insert(id);
                continue;
            }
        }
        // Legacy logs, and shards nobody here can read.
        let key = format!("sha256:{}", sha256(&bytes));
        let ids = match history.content(&key) {
            Some(ids) => ids.to_vec(),
            None => add_content(history, &key, &source.events_path, is_shard, &bytes)
                .map_err(Unread::History)?,
        };
        for id in ids {
            held.insert(id);
        }
    }
    Ok(held)
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// The event a shard file must hold, from its name and size alone (FR-005).
fn known_shard(
    history: &mut WorkHistory,
    path: &Path,
    metadata: &str,
) -> gwt_core::Result<Option<EntryId>> {
    let Some(file_bytes) = metadata
        .split(':')
        .nth(1)
        .and_then(|len| len.parse::<u64>().ok())
    else {
        return Ok(None);
    };
    let mut hash = [0; 32];
    match work_event_shard_path_hash(path).map(|name| hex_decode(name, &mut hash)) {
        Ok(true) => history.shard(&hash, file_bytes),
        _ => Ok(None),
    }
}

fn hex_decode(text: &str, bytes: &mut [u8; 32]) -> bool {
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    pairs.len() == bytes.len()
        && rest.is_empty()
        && pairs.iter().zip(bytes).all(|([high, low], byte)| {
            digit(*high)
                .zip(digit(*low))
                .map(|(high, low)| *byte = high << 4 | low)
                .is_some()
        })
}

/// Take in content nobody read before. Content that is no event file is
/// remembered as holding nothing, so it does not hide its neighbours.
fn add_content(
    history: &mut WorkHistory,
    key: &str,
    path: &Path,
    is_shard: bool,
    bytes: &[u8],
) -> gwt_core::Result<Vec<EntryId>> {
    let text = if is_shard {
        validate_work_event_shard(path, bytes)
    } else {
        Ok(())
    }
    .and_then(|()| {
        std::str::from_utf8(bytes)
            .map_err(|error| GwtError::Other(format!("{} is not UTF-8: {error}", path.display())))
    })
    .inspect_err(|error| tracing::warn!(%error, "work history: event source rejected"))
    .ok();
    history.add_content(key, text)
}

fn take_in_refs(
    history: &mut WorkHistory,
    project_root: &Path,
    refs: &[(String, String)],
    summary: &mut WorkEventsIngestSummary,
) -> gwt_core::Result<()> {
    let place = SourcePlace::default();
    let mut vanished = history
        .source_names()
        .filter(|name| name.starts_with(SOURCE_REF))
        .map(str::to_owned)
        .collect::<HashSet<_>>();
    let mut moved = Vec::new();
    for (refname, commit) in refs {
        let name = format!("{SOURCE_REF}{refname}");
        vanished.remove(&name);
        let revision = group_snapshot("ref-commit-v1", "", [("commit", commit.as_str())]);
        if history.is_current(&name, &revision, &place) {
            summary.sources_skipped += 1;
        } else {
            moved.push((name, revision, commit.clone()));
        }
    }
    for name in vanished {
        history.remove_source(&name);
    }
    let mut splits = REF_BATCH_SPLITS;
    let mut batches = vec![moved.as_slice()];
    while let Some(batch) = batches.pop() {
        if batch.is_empty() {
            continue;
        }
        let commits = batch
            .iter()
            .map(|(_, _, commit)| commit.clone())
            .collect::<Vec<_>>();
        let read = gwt_git::blob::work_event_trees_batch(
            project_root,
            &commits,
            EVENTS_TREE_PATH,
            EVENTS_TREE_DIR,
            |trees| {
                blob_paths(trees)
                    .into_iter()
                    .filter(|(oid, _)| history.content(oid).is_none())
                    .map(|(oid, _)| oid.to_owned())
                    .collect()
            },
        );
        let (trees, blobs) = match read {
            Ok(read) => read,
            // One ref that cannot be read must not hold back the others.
            Err(error) => {
                if batch.len() > 1 && splits > 0 {
                    splits -= 1;
                    let (left, right) = batch.split_at(batch.len() / 2);
                    batches.extend([left, right]);
                } else {
                    tracing::warn!(%error, refs = batch.len(), "work history: origin ref read failed");
                }
                continue;
            }
        };
        add_blobs(history, &trees, &blobs)?;
        let mut tree_entries = HashMap::new();
        for ((name, revision, _), roots) in batch.iter().zip(&trees.roots) {
            let mut held = EntrySet::default();
            for id in roots
                .legacy
                .iter()
                .flat_map(|oid| history.content(oid).unwrap_or_default())
            {
                held.insert(*id);
            }
            if let Some(store) = &roots.store {
                for entry in &trees.trees[store] {
                    if !entry.is_tree {
                        for id in history.content(&entry.oid).unwrap_or_default() {
                            held.insert(*id);
                        }
                        continue;
                    }
                    let ids: &Arc<[EntryId]> =
                        tree_entries.entry(entry.oid.as_str()).or_insert_with(|| {
                            trees.trees[&entry.oid]
                                .iter()
                                .flat_map(|shard| history.content(&shard.oid).unwrap_or_default())
                                .copied()
                                .collect()
                        });
                    for id in ids.iter() {
                        held.insert(*id);
                    }
                }
            }
            summary.sources_ingested += 1;
            history.set_source(name, revision, place.clone(), held);
        }
    }
    Ok(())
}

/// Every event blob the trees reach, with one path it is found at.
fn blob_paths(trees: &WorkEventTrees) -> HashMap<&str, String> {
    let mut paths = HashMap::new();
    let mut listed = HashSet::new();
    for roots in &trees.roots {
        if let Some(legacy) = &roots.legacy {
            paths.insert(legacy.as_str(), EVENTS_TREE_PATH.to_owned());
        }
        let Some(store) = roots.store.as_deref().filter(|store| listed.insert(*store)) else {
            continue;
        };
        for entry in &trees.trees[store] {
            let path = format!("{EVENTS_TREE_DIR}/{}", entry.name);
            if !entry.is_tree {
                add_shard_path(&mut paths, &entry.oid, path);
            } else if is_work_event_bucket_name(entry.name.as_ref())
                && listed.insert(entry.oid.as_str())
            {
                for shard in &trees.trees[&entry.oid] {
                    if !shard.is_tree {
                        add_shard_path(&mut paths, &shard.oid, format!("{path}/{}", shard.name));
                    }
                }
            }
        }
    }
    paths
}

fn add_shard_path<'a>(paths: &mut HashMap<&'a str, String>, oid: &'a str, path: String) {
    if !is_ignorable_work_event_store_entry(Path::new(&path)) {
        paths.entry(oid).or_insert(path);
    }
}

fn add_blobs(
    history: &mut WorkHistory,
    trees: &WorkEventTrees,
    blobs: &WorkEventBlobContents,
) -> gwt_core::Result<()> {
    let paths = blob_paths(trees);
    // The corpus keeps the order events were read in; make it reproducible.
    let mut blobs = blobs.iter().collect::<Vec<_>>();
    blobs.sort_by_key(|(oid, _)| *oid);
    for (oid, bytes) in blobs {
        let Some(path) = paths.get(oid.as_str()) else {
            continue;
        };
        add_content(
            history,
            oid,
            Path::new(path),
            path != EVENTS_TREE_PATH,
            bytes,
        )?;
    }
    Ok(())
}
