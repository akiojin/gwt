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
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant, UNIX_EPOCH},
};

use gwt_core::{
    file_version::FileVersion,
    work_history::{works_need_recovery, EntryId, EntrySet, SourcePlace, WorkHistory},
    GwtError,
};
use gwt_git::blob::{TreeBlobEntry, WorkEventBlobContents, WorkEventTrees};

use super::{
    group_snapshot, is_ignorable_work_event_store_entry, is_work_event_bucket_name,
    scan_recovered_events, scan_worktree_entry, shard_snapshot_path,
    store_watch::{self, StoreWatch},
    validate_work_event_shard, was_scanned_at_rest, work_event_shard_path_hash,
    workspace_state_load_error, worktree_group_name, CheckedOutShards, DeferredSidecar,
    IntakeGroup, ScanPart, ShardScan, VerifiedGroupLookup, WorkEventsIngestSummary,
    WorkEventsRebuildCause, WorkEventsSourceKind, WorktreeEventScan, EVENTS_TREE_DIR,
    EVENTS_TREE_PATH, SOURCE_CONTEXT_FINGERPRINT_VERSION, SOURCE_RECOVERED, SOURCE_REF,
    SOURCE_WORKTREE,
};
use crate::worktree_inventory::WorktreeEntry;

/// Git reads one failing batch of refs may be split into.
const REF_BATCH_SPLITS: usize = 48;

pub(super) enum Outcome {
    Done(WorkEventsIngestSummary),
    /// The Works must be recovered from complete sources first (FR-016).
    NeedsRecovery,
}

/// How long one pass reads worktree files before it publishes what it has. A
/// slow disk must not keep the Works from everything else that waits for them.
pub(super) const PASS_LIMIT: Duration = Duration::from_secs(60);

/// Where one pass has to stop.
struct PassLimit {
    limit: Duration,
    started: Instant,
    /// The first new thing this pass read.
    progressed: Option<Instant>,
    /// Worktrees this pass is through with.
    looked_at: usize,
}

impl PassLimit {
    fn new(limit: Duration) -> Self {
        Self {
            limit,
            started: Instant::now(),
            progressed: None,
            looked_at: 0,
        }
    }

    fn progressed(&mut self) {
        self.progressed.get_or_insert_with(Instant::now);
    }

    /// Between two worktrees: the round remembers those behind it.
    fn ends_here(&self) -> bool {
        self.looked_at > 0 && self.started.elapsed() >= self.limit
    }

    /// Within one worktree, whose files the next pass goes through from the
    /// first. Whatever it must look at again before something new comes never
    /// uses its time up.
    fn ends_within(&self) -> bool {
        self.progressed
            .is_some_and(|since| since.elapsed() >= self.limit)
    }
}

/// The worktrees a round is through with, and whether each held a source. A
/// round is as many passes as it takes to look at every worktree once: a
/// checkout somebody works in has something new for every pass, and must
/// neither hold back the ones behind it nor keep the passes coming.
type Round = HashMap<String, bool>;

/// The unfinished round of each project's history. Another process, or the
/// next start, begins a new one.
fn rounds() -> MutexGuard<'static, BTreeMap<PathBuf, Round>> {
    static ROUNDS: Mutex<BTreeMap<PathBuf, Round>> = Mutex::new(BTreeMap::new());
    ROUNDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Scans of stores in which something happens again and again, by the history
/// and the worktree. A sidecar is megabytes, so it is written once nothing more
/// happened since the last pass. A gwt that ends before goes by the one on
/// disk, and lists again what moved since.
type Unsaved = HashMap<(PathBuf, String), DeferredSidecar>;

fn unsaved() -> MutexGuard<'static, Unsaved> {
    static UNSAVED: OnceLock<Mutex<Unsaved>> = OnceLock::new();
    let unsaved = UNSAVED.get_or_init(Default::default);
    unsaved.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One pass. An error leaves everything as it was for the next one.
pub(super) fn ingest(
    project_root: &Path,
    work_items_path: &Path,
    state_path: &Path,
    inventory: Option<&[WorktreeEntry]>,
    limit: Duration,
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
    // Git hands over all the blobs of the refs at once, and a worktree's files
    // are mostly the same events, which then need not be opened one by one.
    match gwt_git::refs::list_origin_refs_with_commit(project_root) {
        Ok(refs) => take_in_refs(&mut history, project_root, &refs, &mut summary)?,
        Err(error) => tracing::warn!(%error, "work history: origin ref discovery failed"),
    }
    phases.mark("ref_read");
    let mut limit = PassLimit::new(limit);
    let mut round = rounds().remove(history.dir()).unwrap_or_default();
    if let Some(entries) = entries {
        // Without a watch every store is looked at.
        store_watch::note_listed(project_root, entries.iter().map(|entry| entry.path.clone()));
        let watch = store_watch::of(project_root);
        let watch = watch.as_deref();
        take_in_worktrees(
            &mut history,
            entries,
            watch,
            &mut summary,
            &mut limit,
            &mut round,
        )?;
    }
    if !summary.unfinished {
        take_in_recovered(&mut history, project_root, &mut summary, &mut limit)?;
    }
    if summary.unfinished {
        rounds().insert(history.dir().to_path_buf(), round);
    }
    phases.mark("worktree_scan");
    if summary.unfinished {
        tracing::info!(
            sources = summary.sources_ingested,
            "work history: pass reached its limit; the next one goes on"
        );
    }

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
    watch: Option<&StoreWatch>,
    summary: &mut WorkEventsIngestSummary,
    limit: &mut PassLimit,
    round: &mut Round,
) -> gwt_core::Result<()> {
    let scans_dir = history.dir().join("worktree-scans");
    let folded = history
        .revisions()
        .filter(|(name, _)| name.starts_with(SOURCE_WORKTREE))
        .map(|(name, revision)| (name.to_owned(), revision.to_owned()))
        .collect::<HashMap<_, _>>();
    let lookup = std::cell::Cell::new(Some(VerifiedGroupLookup::Intake(&folded)));
    let mut vanished = folded.keys().cloned().collect::<HashSet<_>>();
    // Before anything is read: what moves from here on is for the next pass.
    let mut doubts = BTreeMap::<_, usize>::new();
    let position = watch.and_then(|watch| {
        watch.look_again();
        watch.position()
    });
    for entry in entries {
        let name = worktree_group_name(entry);
        // A history that lost the source since needs it again.
        let behind = round
            .get(&name)
            .is_some_and(|held| !held || folded.contains_key(&name));
        if behind {
            vanished.remove(&name);
            continue;
        }
        let place = SourcePlace {
            branch: entry.branch.clone(),
            root: Some(entry.path.clone()),
        };
        let unchanged = watch.and_then(|watch| watch.unchanged(&name, &entry.path));
        // The history must still hold what was found there.
        if let Some(revision) = unchanged.filter(|found| found.as_ref() == folded.get(&name)) {
            vanished.remove(&name);
            drop(unsaved().remove(&(scans_dir.clone(), name.clone())));
            round.insert(name.clone(), revision.is_some());
            if let Some(revision) = revision {
                summary.sources_skipped += 1;
                if !history.is_current(&name, &revision, &place) {
                    history.relocate_source(&name, place);
                }
            }
            continue;
        }
        if summary.unfinished || limit.ends_here() {
            summary.unfinished = true;
            vanished.remove(&name);
            continue;
        }
        limit.looked_at += 1;
        let doubt = watch.map_or("no watch", |watch| watch.doubt(&name, &entry.path));
        *doubts.entry(doubt).or_default() += 1;
        round.insert(name.clone(), false);
        let looked_at = |revision| {
            if let Some((watch, position)) = watch.zip(position) {
                watch.looked_at(&name, &entry.path, position, revision);
            }
        };
        // Not before a scan is kept in its file: the next start goes by that.
        let looked_at_group = |group: IntakeGroup| {
            let mut kept = group.verified_snapshot;
            if position.is_some() && !kept {
                kept = was_scanned_at_rest(&scans_dir, &name);
                let key = (scans_dir.clone(), name.clone());
                let earlier = unsaved().remove(&key);
                let at_rest = (earlier.as_ref()).is_some_and(|it| it.finds_the_same(&group));
                if let Some(earlier) = earlier {
                    earlier.forget();
                }
                if kept && !at_rest {
                    unsaved().insert(key, group.sidecar.save_later());
                } else {
                    drop(group.sidecar);
                    kept = was_scanned_at_rest(&scans_dir, &name);
                }
            }
            if kept {
                looked_at(Some(group.snapshot));
            }
        };
        // A pass that comes right after the checkout keeps nothing, so the next
        // one is spared the same files again.
        let checked_out = if cfg!(unix) && !was_scanned_at_rest(&scans_dir, &name) {
            checked_out_shards(history, &entry.path)?
        } else {
            CheckedOut::default()
        };
        let scan = |names| {
            scan_worktree_entry(entry, Some(&scans_dir), Some(&lookup), names)
                .map(WorktreeEventScan::into_intake_group)
        };
        let mut scanned = scan(Some(&checked_out.names));
        if !checked_out.still_stands(&entry.path) {
            scanned = scan(None);
        }
        let group = match scanned {
            Ok(Some(group)) => group,
            // No event store: whatever this worktree held is gone.
            Ok(None) => {
                looked_at(None);
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "work history: worktree event source discovery failed");
                vanished.remove(&name);
                continue;
            }
        };
        vanished.remove(&name);
        round.insert(name.clone(), true);
        if history.is_current(&name, &group.snapshot, &place) {
            summary.sources_skipped += 1;
            looked_at_group(group);
            continue;
        }
        if group.verified_snapshot {
            history.relocate_source(&name, place);
            looked_at_group(group);
            continue;
        }
        match held_by_worktree(history, &group, limit) {
            Ok(held) => {
                let whole = !held.unfinished;
                if !whole {
                    round.remove(&name);
                }
                take_in_group(history, &name, &group, place, held, summary, limit);
                if whole {
                    looked_at_group(group);
                }
            }
            // The scan is kept as it was, so the next pass looks again.
            Err(Unread::Source(error)) => {
                tracing::warn!(%error, source = %name, "work history: worktree event read failed");
            }
            Err(Unread::History(error)) => return Err(error),
        }
    }
    note_looked_at(entries.len(), &doubts, watch);
    for name in vanished {
        history.remove_source(&name);
        let sidecar = shard_snapshot_path(&scans_dir, &name);
        if let Some(unsaved) = unsaved().remove(&(scans_dir.clone(), name)) {
            unsaved.forget();
        }
        let _ = std::fs::remove_file(sidecar);
    }
    Ok(())
}

/// More than the few that move, come new or are looked at again.
const MANY_STORES: usize = 32;

/// Why a pass looked at many stores: for the log, because on a busy host that is
/// most of what the pass costs.
fn note_looked_at(stores: usize, doubts: &BTreeMap<&str, usize>, watch: Option<&StoreWatch>) {
    let wide = watch.and_then(StoreWatch::take_wide_change);
    let looked_at: usize = doubts.values().sum();
    if looked_at <= MANY_STORES {
        return;
    }
    let wide = wide.unwrap_or_else(|| "none".to_owned());
    let reason = format!("{doubts:?}, last wide change: {wide}");
    tracing::info!(
        stores,
        looked_at,
        reason,
        "work history: many stores were looked at"
    );
}

/// Issue #8302: an event that was moved before any pass read it is nowhere
/// else.
fn take_in_recovered(
    history: &mut WorkHistory,
    project_root: &Path,
    summary: &mut WorkEventsIngestSummary,
    limit: &mut PassLimit,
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
    match held_by_worktree(history, &group, limit) {
        Ok(held) => take_in_group(
            history,
            SOURCE_RECOVERED,
            &group,
            place,
            held,
            summary,
            limit,
        ),
        // The scan is kept as it was, so the next pass looks again.
        Err(Unread::Source(error)) => {
            tracing::warn!(%error, "work history: recovered event read failed");
        }
        Err(Unread::History(error)) => return Err(error),
    }
    Ok(())
}

/// The event files Git wrote into a new worktree.
#[derive(Default)]
struct CheckedOut {
    names: CheckedOutShards,
    /// The index that says so, and what it holds.
    index: Option<FileVersion>,
    files: Vec<TreeBlobEntry>,
}

impl CheckedOut {
    /// Whether Git wrote none of the files since, so that what was listed in
    /// between are these. `git status` puts a new index in place too.
    fn still_stands(&self, worktree: &Path) -> bool {
        let now = index_at_rest(worktree);
        self.names.is_empty()
            || now == self.index
            || now.is_some()
                && gwt_git::blob::index_files(worktree, EVENTS_TREE_DIR)
                    .is_ok_and(|files| files == self.files)
                && index_at_rest(worktree) == now
    }
}

/// The index of `worktree`; `None` while Git changes the checkout. It holds the
/// lock from before it touches the first file, and puts a new index in place
/// after the last one.
fn index_at_rest(worktree: &Path) -> Option<FileVersion> {
    let git_dir = gwt_core::repo_hash::resolve_git_dir(worktree)?;
    let changing = std::fs::symlink_metadata(git_dir.join("index.lock")).is_ok();
    (!changing)
        .then(|| FileVersion::read(&git_dir.join("index")))
        .flatten()
}

/// The names of the event files Git wrote into a new worktree, as long as the
/// history knows exactly one event each of them can be (FR-005e). A checkout
/// holds tens of thousands of them, and asking the disk for the size of each
/// took longer than everything else a new worktree costs. Windows hands the
/// size over with the name.
fn checked_out_shards(history: &mut WorkHistory, worktree: &Path) -> gwt_core::Result<CheckedOut> {
    let mut checked_out = CheckedOut::default();
    if !worktree.join(EVENTS_TREE_DIR).is_dir() {
        return Ok(checked_out);
    }
    checked_out.index = index_at_rest(worktree);
    if checked_out.index.is_none() {
        return Ok(checked_out);
    }
    let files = match gwt_git::blob::index_files(worktree, EVENTS_TREE_DIR) {
        Ok(files) => files,
        Err(error) => {
            // Then every file is looked at.
            tracing::warn!(%error, "work history: the index of a worktree could not be read");
            return Ok(checked_out);
        }
    };
    for file in &files {
        let path = Path::new(&file.path);
        // The refs brought in nearly all of them.
        let held = match history.content(&file.oid) {
            Some(&[id]) => id,
            _ => continue,
        };
        if only_shard(history, path)? == Some(held) {
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                checked_out.names.insert(name.to_owned());
            }
        }
    }
    checked_out.files = files;
    #[cfg(test)]
    BEFORE_LISTING.with_borrow_mut(|act| act.take().map(|act| act()));
    Ok(checked_out)
}

#[cfg(test)]
thread_local! {
    /// Files that were matched with an event by their names.
    static MATCHED_SHARDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// What another program does between the read of the index and the listing.
    static BEFORE_LISTING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// The one event the history holds under the name of this file.
fn only_shard(history: &mut WorkHistory, path: &Path) -> gwt_core::Result<Option<EntryId>> {
    let mut hash = [0; 32];
    match work_event_shard_path_hash(path).map(|name| hex_decode(name, &mut hash)) {
        Ok(true) => history.only_shard(&hash),
        _ => Ok(None),
    }
}

enum Unread {
    /// This source could not be read right now.
    Source(GwtError),
    History(GwtError),
}

/// What was read of one group of files.
struct Held {
    entries: EntrySet,
    /// The pass reached its limit before the group's last file.
    unfinished: bool,
}

fn take_in_group(
    history: &mut WorkHistory,
    name: &str,
    group: &IntakeGroup,
    place: SourcePlace,
    held: Held,
    summary: &mut WorkEventsIngestSummary,
    limit: &mut PassLimit,
) {
    summary.sources_ingested += 1;
    if held.unfinished {
        summary.unfinished = true;
        history.set_unfinished_source(name, place, held.entries);
    } else {
        history.set_source(name, &group.snapshot, place, held.entries);
    }
    limit.progressed();
}

fn held_by_worktree(
    history: &mut WorkHistory,
    group: &IntakeGroup,
    limit: &mut PassLimit,
) -> Result<Held, Unread> {
    let mut held = EntrySet::default();
    for part in &group.parts {
        let whole = match part {
            ScanPart::Source(source) => {
                let is_shard = matches!(source.kind, WorkEventsSourceKind::Shard);
                let known = is_shard
                    .then(|| known_shard(history, &source.events_path, source.stat_len()))
                    .transpose()
                    .map_err(Unread::History)?
                    .flatten();
                match known {
                    Some(id) => {
                        held.insert(id);
                        true
                    }
                    None => read_source(history, &source.events_path, is_shard, &mut held, limit)?,
                }
            }
            ScanPart::Bucket(_, dir, shards) => {
                held_by_bucket(history, dir, shards, &mut held, limit)?
            }
        };
        if !whole {
            return Ok(Held {
                entries: held,
                unfinished: true,
            });
        }
    }
    Ok(Held {
        entries: held,
        unfinished: false,
    })
}

/// The events of one bucket. Which these are is asked once for each scan of it:
/// a worktree somebody works in holds tens of thousands, and gains one in one
/// bucket (FR-005h). `false`: the pass reached its limit within the bucket.
fn held_by_bucket(
    history: &mut WorkHistory,
    dir: &Path,
    shards: &ShardScan,
    held: &mut EntrySet,
    limit: &mut PassLimit,
) -> Result<bool, Unread> {
    let numbering = history.numbering();
    let before = shards.held().clone();
    if let Some((_, ids)) = before.filter(|(of, _)| *of == numbering) {
        for id in ids.iter() {
            held.insert(*id);
        }
        return Ok(true);
    }
    let mut ids = Vec::with_capacity(shards.len());
    for shard in shards.iter() {
        let path = dir.join(&*shard.name);
        let len = shard.stat.map(|(len, _)| len);
        match known_shard(history, &path, len).map_err(Unread::History)? {
            Some(id) => {
                held.insert(id);
                ids.push(id);
            }
            None if read_source(history, &path, true, held, limit)? => {}
            None => return Ok(false),
        }
    }
    // A file that had to be opened is looked at again.
    if ids.len() == shards.len() {
        *shards.held() = Some((numbering, ids.into()));
    }
    Ok(true)
}

/// Open one file. `false`: the pass reached its limit, and it stays unread.
fn read_source(
    history: &mut WorkHistory,
    path: &Path,
    is_shard: bool,
    held: &mut EntrySet,
    limit: &mut PassLimit,
) -> Result<bool, Unread> {
    if limit.ends_within() {
        return Ok(false);
    }
    let bytes = std::fs::read(path).map_err(|error| Unread::Source(error.into()))?;
    if is_shard && validate_work_event_shard(path, &bytes).is_ok() {
        let before = history.event_count().map_err(Unread::History)?;
        let known = std::str::from_utf8(&bytes)
            .ok()
            .map(|line| history.add_shard(line))
            .transpose()
            .map_err(Unread::History)?;
        // A file its name does not settle is opened by every pass that
        // gets here, so only an event that was not there is a step on.
        if history.event_count().map_err(Unread::History)? > before {
            limit.progressed();
        }
        if let Some(id) = known.flatten() {
            held.insert(id);
            return Ok(true);
        }
    }
    // Legacy logs, and shards nobody here can read.
    let key = format!("sha256:{}", sha256(&bytes));
    let ids = match history.content(&key) {
        Some(ids) => ids.to_vec(),
        None => {
            limit.progressed();
            add_content(history, &key, path, is_shard, &bytes).map_err(Unread::History)?
        }
    };
    for id in ids {
        held.insert(id);
    }
    Ok(true)
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// The event a shard file must hold, from its name and size alone (FR-005).
/// `None` for the size of one of [`CheckedOutShards`].
fn known_shard(
    history: &mut WorkHistory,
    path: &Path,
    file_bytes: Option<u64>,
) -> gwt_core::Result<Option<EntryId>> {
    #[cfg(test)]
    MATCHED_SHARDS.set(MATCHED_SHARDS.get() + 1);
    let file_bytes = if file_bytes.is_none() {
        if let Some(id) = only_shard(history, path)? {
            return Ok(Some(id));
        }
        // Another event of this name came to be known since.
        std::fs::symlink_metadata(path).ok().map(|file| file.len())
    } else {
        file_bytes
    };
    let Some(file_bytes) = file_bytes else {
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
