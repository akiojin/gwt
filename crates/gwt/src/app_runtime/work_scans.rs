//! Filesystem inputs for the Workspace background scans.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, PoisonError, RwLock,
    },
    time::SystemTime,
};

mod worktree_status;

pub(super) use worktree_status::WorktreeStatusCache;

use gwt::project_work_events::store_watch::{is_of_the_store, worktrees_listed, StoreWatch};
use notify::Watcher;
use sha2::{Digest, Sha256};

/// Watches kept beside the first one before all roots share one again. Each
/// is a thread of its own.
const MAX_ADDED_WATCHES: usize = 16;

/// FSEvents names the folder whose changes it did not list one by one, and goes
/// on watching. Elsewhere a watch that lost changes may also lack new folders.
const RESCANS_ARE_LOCAL: bool = cfg!(target_os = "macos");

/// From this many roots in one folder on, that folder is watched in their place;
/// from fewer while there are too many to watch.
/// FSEvents keeps every folder above a watched path open, some ten files for
/// each path, and macOS starts no process whose pipes are numbered above 10,240.
/// With the finished worktrees of a busy host watched one by one, Git did not
/// start, the watch was given up for that, and every scan asked about all of
/// them. Elsewhere a watch costs by the folders below it.
const SHARED_FOLDER_FROM: &[usize] = if cfg!(target_os = "macos") {
    &[16, 4, 2]
} else {
    &[]
};

/// Fewer would do for any layout gwt makes. With more, nothing is watched.
const MAX_SHARED_FOLDERS: usize = 256;

#[derive(Default)]
pub(super) struct WorkScanInputs {
    roots: Option<WatchRoots>,
    /// The first covers the roots of its time; every worktree that came later
    /// has its own. Replacing a watch would lose what happens meanwhile, and
    /// with it every verdict taken under it.
    watchers: Vec<notify::RecommendedWatcher>,
    /// What the watches cover, with everything below.
    watching: Vec<RootStamp>,
    /// `roots` as the callbacks of all watches read them.
    watched: Arc<RwLock<Option<Arc<RootIndex>>>>,
    revision: Arc<AtomicU64>,
    healthy: Arc<AtomicBool>,
    external: Option<ExternalGitInputs>,
    /// What moved since the roots and the external inputs were last taken in.
    changes: Arc<Mutex<StatusChanges>>,
    /// What moved in the event stores, for the intake of the Work history.
    stores: Option<WatchedStores>,
    /// Worktrees whose status nobody asks for, mostly of finished work. Their
    /// event stores are still in every pass of the intake, so they are told of
    /// to `stores` where the watches cover them anyway.
    finished: Vec<PathBuf>,
}

/// Ends with the watches that tell it what moved.
struct WatchedStores(Arc<StoreWatch>);

impl Drop for WatchedStores {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// Which `git status` answers a change can alter, numbered in arrival order.
#[derive(Default)]
struct StatusChanges {
    latest: u64,
    everywhere: u64,
    unknown: u64,
    worktrees: HashMap<PathBuf, u64>,
    /// By branch: a commit moves what the worktrees on it are compared with.
    heads: HashMap<String, u64>,
    /// Roots that were moved or removed: their watch may have ended.
    lost: BTreeSet<PathBuf>,
    /// What the newest `everywhere` or `unknown` change was, for the log.
    reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum StatusScope {
    /// Something that counts for every worktree changed.
    Everywhere,
    /// Something may have changed, and it is not known where: what each
    /// worktree shows tells which of them to ask about.
    Unknown,
    Worktree(PathBuf),
    Head(String),
}

impl StatusChanges {
    fn note(&mut self, scopes: Vec<StatusScope>) {
        if scopes.is_empty() {
            return;
        }
        self.latest += 1;
        for scope in scopes {
            match scope {
                StatusScope::Everywhere => self.everywhere = self.latest,
                StatusScope::Unknown => self.unknown = self.latest,
                StatusScope::Worktree(path) => {
                    self.worktrees.insert(path, self.latest);
                }
                StatusScope::Head(branch) => {
                    self.heads.insert(branch, self.latest);
                }
            }
        }
    }

    fn moved_since(&self, worktree: &Path, head: Option<&str>, position: u64) -> bool {
        self.unknown > position || self.surely_moved_since(worktree, head, position)
    }

    /// Without the changes that are only known to be somewhere.
    fn surely_moved_since(&self, worktree: &Path, head: Option<&str>, position: u64) -> bool {
        let later = |change: Option<&u64>| change.is_some_and(|change| *change > position);
        self.everywhere > position
            || later(self.worktrees.get(worktree))
            || later(head.and_then(|head| self.heads.get(head)))
    }
}

impl WorkScanInputs {
    /// Subscribe before measuring Git, then compare `current_revision` after
    /// measuring. Missing roots and unreliable notifications disable reuse.
    pub(super) fn observe(
        &mut self,
        project_root: &Path,
        worktree_paths: &[PathBuf],
    ) -> Option<u64> {
        self.observe_roots(project_root, worktree_paths)?;
        let roots = self.roots.as_ref()?;
        let repository = gwt_git::worktree::effective_repo_root(project_root);
        let repository = dunce::canonicalize(repository).ok()?;
        let mut contexts = vec![repository.clone()];
        contexts.extend(
            roots
                .worktrees
                .iter()
                .filter(|path| **path != repository)
                .cloned(),
        );
        // A worktree that came or went leaves what the others read as it was.
        let followed = self
            .external
            .as_mut()
            .is_some_and(|inputs| inputs.follow(&contexts, roots));
        if !followed {
            let first = self.external.is_none();
            let inputs = match ExternalGitInputs::discover(contexts, roots) {
                Ok(inputs) => inputs,
                Err(reason) => {
                    note_new_start(reason, roots);
                    self.clear();
                    return None;
                }
            };
            if !first {
                note_new_start("a Git setting changed", roots);
            }
            self.external = Some(inputs);
            self.revision.fetch_add(1, Ordering::SeqCst);
            // The answers know the settings they were given under.
            let mut changes = self.status_changes();
            changes.note(vec![StatusScope::Unknown]);
            changes.reason = Some("a Git setting changed, or was read first".to_owned());
        }
        self.current_revision()
    }

    fn status_changes(&self) -> std::sync::MutexGuard<'_, StatusChanges> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The watched worktree and the newest change so far, while every change to
    /// it is certain to be noticed. The caller has just observed the external
    /// inputs, so they are not read again for each worktree.
    fn status_position(&self, worktree: &Path) -> Option<(PathBuf, u64)> {
        self.external.as_ref()?;
        self.watcher_revision()?;
        let worktree = dunce::canonicalize(worktree).ok()?;
        let watched = self.roots.as_ref()?.worktrees.contains(&worktree);
        watched.then(|| (worktree, self.status_changes().latest))
    }

    /// The settings that count for every worktree, in short. `None` while Git
    /// does not tell them.
    fn settings_digest(&self) -> Option<String> {
        let roots = self.roots.as_ref()?;
        // What one worktree has for itself is looked at with that worktree.
        let own = roots.common.join("worktrees");
        let worktrees: HashSet<_> = roots.worktrees.iter().map(PathBuf::as_path).collect();
        let external = self.external.as_ref()?;
        let place_of = |path: &'_ Path| -> Option<PathBuf> {
            let mut above = path.ancestors();
            let worktree = above.find(|folder| worktrees.contains(folder))?;
            let place = path.strip_prefix(worktree).ok()?;
            let inside = !path.starts_with(&roots.common) && !leads_up(place);
            inside.then(|| place.to_path_buf())
        };
        // A relative name in the settings is a file of its own in each worktree.
        // One that is named in a single worktree counts for all of them.
        let mut places: HashMap<PathBuf, usize> = HashMap::new();
        for place in external.files.iter().filter_map(|(path, _)| place_of(path)) {
            *places.entry(place).or_default() += 1;
        }
        let of_each = |place| worktrees.len() > 1 && places[&place] >= worktrees.len();
        // By one name for each file, so that a new worktree beside the others
        // adds nothing when `../ignore` is the same file from all of them.
        let mut shared = BTreeMap::new();
        for (path, content) in &external.files {
            let name = path.file_name();
            let told = name.is_some_and(|name| name == "HEAD" || name == "packed-refs");
            if !told && !path.starts_with(&own) && !place_of(path).is_some_and(of_each) {
                shared.insert(seen_from_outside(path, &worktrees), content.as_ref());
            }
        }
        let mut digest = Sha256::new();
        for (path, content) in shared {
            digest.update(path.as_os_str().as_encoded_bytes());
            digest.update([0]);
            digest.update(content.map_or([0; 33], |content| {
                let mut known = [1; 33];
                known[1..].copy_from_slice(content);
                known
            }));
        }
        for (name, value) in &external.environment {
            for text in [name, value] {
                digest.update(text.as_encoded_bytes());
                digest.update([0]);
            }
        }
        Some(format!("{:x}", digest.finalize()))
    }

    fn observe_roots(&mut self, project_root: &Path, worktree_paths: &[PathBuf]) -> Option<u64> {
        let Some(roots) = WatchRoots::capture(project_root, worktree_paths) else {
            let worktrees = worktree_paths.len();
            tracing::info!(
                worktrees,
                "a repository cannot be watched; each scan asks Git about all of its worktrees"
            );
            self.clear();
            return None;
        };
        let finished = finished_worktrees(&roots, &worktrees_listed(project_root));
        let watched = self.watcher_revision().is_some();
        let lost = self.status_changes().lost.clone();
        if watched && lost.is_empty() && self.roots.as_ref() == Some(&roots) {
            self.cover_finished(finished);
            return self.watcher_revision();
        }
        if !(watched && self.follow(&roots, &lost)) {
            let reason = match (&self.roots, watched) {
                (None, _) => "first look",
                (_, false) => "the watch missed changes",
                _ => "what stays was replaced, or too many came",
            };
            note_new_start(reason, &roots);
            self.clear();
            self.revision.fetch_add(1, Ordering::SeqCst);
            // A late callback from the previous subscription must not poison
            // the replacement watch's health.
            self.healthy = Arc::new(AtomicBool::new(true));
            self.changes = Arc::default();
            self.watched = Arc::new(RwLock::new(Some(Arc::new(roots.index()))));
            let stores = StoreWatch::begin(project_root);
            self.stores = Some(WatchedStores(Arc::clone(&stores)));
            let paths: Vec<_> = roots.stamps.iter().map(|it| it.path.as_path()).collect();
            let folders = folders_to_watch_beside(&paths, &finished, SHARED_FOLDER_FROM);
            let Some(watcher) = folders.as_ref().and_then(|folders| self.watch(folders)) else {
                self.clear();
                return None;
            };
            stores.cover(&roots.worktrees, &roots.worktrees);
            self.roots = Some(roots);
            self.watchers = vec![watcher];
            self.watching = stamps_of_folders(folders.unwrap_or_default());
        }
        self.cover_finished(finished);
        self.watcher_revision()
    }

    /// Tell `stores` of the `finished` worktrees below a watched folder. No
    /// watch begins for them.
    fn cover_finished(&mut self, mut finished: Vec<PathBuf>) {
        // A folder with none of the roots in it may have been replaced, and
        // nobody else looks: its watch says nothing about the new one.
        self.watching
            .retain(|folder| RootStamp::capture(folder.path.clone()).as_ref() == Some(folder));
        let (Some(WatchedStores(stores)), Some(roots)) = (&self.stores, &self.roots) else {
            return;
        };
        finished.retain(|worktree| self.is_below_a_watch(worktree));
        let added: Vec<_> = (finished.iter())
            .filter(|worktree| stores.newest_change(worktree).is_none())
            .cloned()
            .collect();
        if added.is_empty() && finished == self.finished {
            return;
        }
        // First the roots, so that no notice of them is left out.
        *self.watched.write().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::new(roots.index().with_finished(&finished)));
        stores.cover(&added, &[&roots.worktrees[..], &finished].concat());
        self.finished = finished;
    }

    fn is_below_a_watch(&self, worktree: &Path) -> bool {
        let covers =
            |folder: &RootStamp| folder.path != *worktree && worktree.starts_with(&folder.path);
        self.watching.iter().any(covers)
    }

    /// Take over `roots` without giving up the watches on what stays. `false`
    /// when something that stays was replaced, so that all has to start again.
    /// `lost` are roots whose watch may have ended; one that is still there gets
    /// a new one.
    fn follow(&mut self, roots: &WatchRoots, lost: &BTreeSet<PathBuf>) -> bool {
        let Some(known) = &self.roots else {
            return false;
        };
        if lost.contains(&roots.common) {
            return false;
        }
        let stamps_of = |roots: &WatchRoots| -> HashMap<PathBuf, RootStamp> {
            let stamps = roots.stamps.iter().cloned();
            stamps.map(|stamp| (stamp.path.clone(), stamp)).collect()
        };
        let before = stamps_of(known);
        let kept = |stamp: &RootStamp| before.get(&stamp.path).is_none_or(|old| old == stamp);
        let same_git_dir = |(worktree, git_dir): (&PathBuf, &PathBuf)| {
            let before = known.git_dirs.get(worktree);
            before.is_none_or(|before| before == git_dir)
        };
        if known.common != roots.common
            || !roots.stamps.iter().all(kept)
            || !roots.git_dirs.iter().all(same_git_dir)
        {
            return false;
        }
        // The watch of a folder that ended says nothing about another one that
        // took its place, or that came below it (such as `work/a/b` after
        // `work/a`), even where the path is the same.
        let after: HashSet<_> = roots.stamps.iter().map(|stamp| &stamp.path).collect();
        self.watching.retain(|folder| {
            !lost.contains(&folder.path)
                && (after.contains(&folder.path) || !before.contains_key(&folder.path))
                && RootStamp::capture(folder.path.clone()).as_ref() == Some(folder)
        });
        // Everything in the common Git directory is watched from the start.
        let added = roots
            .stamps
            .iter()
            .map(|stamp| stamp.path.as_path())
            .filter(|path| !before.contains_key(*path) || lost.contains(*path))
            .filter(|path| !path.starts_with(&roots.common))
            .filter(|path| !self.is_below_a_watch(path));
        let added = watched_folders(&outermost(added), None);
        if !added.is_empty() && self.watchers.len() > MAX_ADDED_WATCHES {
            return false;
        }
        let new_worktrees: Vec<_> = roots
            .worktrees
            .iter()
            .filter(|worktree| !known.worktrees.contains(worktree) || lost.contains(*worktree))
            .cloned()
            .collect();
        // Those that are taken up again are among the roots now.
        let mut finished = std::mem::take(&mut self.finished);
        finished.retain(|worktree| {
            self.is_below_a_watch(worktree) && !roots.worktrees.contains(worktree)
        });
        // First the roots, so that no notice of the new watch is misread.
        *self.watched.write().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::new(roots.index().with_finished(&finished)));
        if !added.is_empty() {
            let Some(watcher) = self.watch(&added) else {
                return false;
            };
            self.watchers.push(watcher);
            self.watching.extend(stamps_of_folders(added));
        }
        // It may have been scanned before, with nobody looking since.
        {
            let mut changes = self.status_changes();
            let scopes = new_worktrees.iter().cloned();
            changes.note(scopes.map(StatusScope::Worktree).collect());
            changes.lost.retain(|root| !lost.contains(root));
        }
        if let Some(WatchedStores(stores)) = &self.stores {
            stores.cover(&new_worktrees, &[&roots.worktrees[..], &finished].concat());
        }
        self.finished = finished;
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.roots = Some(roots.clone());
        true
    }

    fn watch(&self, folders: &[PathBuf]) -> Option<notify::RecommendedWatcher> {
        let reader = self.reader();
        let mut sieve = NoticeSieve {
            watched: Arc::clone(&self.watched),
            elsewhere: None,
        };
        let watcher = notify::recommended_watcher(move |notice| {
            if sieve.keeps(&notice) {
                reader.read(notice);
            }
        });
        // Together: macOS starts all of them again for each one that is added.
        let operations = folders.iter().map(notify::PathOp::watch_recursive);
        let watching = watcher.and_then(|mut watcher| {
            watcher.update_paths(operations.collect())?;
            Ok(watcher)
        });
        watching
            .inspect_err(|error| {
                let folders = folders.len();
                tracing::warn!(%error, folders, "worktrees cannot be watched; each scan asks Git about all of them");
            })
            .ok()
    }

    fn reader(&self) -> NoticeReader {
        NoticeReader {
            changes: Arc::clone(&self.changes),
            revision: Arc::clone(&self.revision),
            healthy: Arc::clone(&self.healthy),
            watched: Arc::clone(&self.watched),
            stores: self.stores.as_ref().map(|stores| Arc::clone(&stores.0)),
        }
    }

    pub(super) fn current_revision(&self) -> Option<u64> {
        if self
            .external
            .as_ref()
            .is_some_and(|inputs| !inputs.is_current())
        {
            return None;
        }
        self.watcher_revision()
    }

    fn watcher_revision(&self) -> Option<u64> {
        let revision = self.revision.load(Ordering::SeqCst);
        (!self.watchers.is_empty() && self.healthy.load(Ordering::SeqCst)).then_some(revision)
    }

    fn clear(&mut self) {
        self.healthy.store(false, Ordering::SeqCst);
        self.watchers.clear();
        self.watching.clear();
        self.roots = None;
        self.external = None;
        self.stores = None;
        self.finished.clear();
    }
}

/// What a watch tells goes into these.
struct NoticeReader {
    changes: Arc<Mutex<StatusChanges>>,
    revision: Arc<AtomicU64>,
    healthy: Arc<AtomicBool>,
    watched: Arc<RwLock<Option<Arc<RootIndex>>>>,
    stores: Option<Arc<StoreWatch>>,
}

impl NoticeReader {
    fn read(&self, event: notify::Result<notify::Event>) {
        let roots = self
            .watched
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(roots) = roots else {
            return;
        };
        if let Some(stores) = &self.stores {
            stores.note(&event, RESCANS_ARE_LOCAL);
        }
        let lost = event
            .as_ref()
            .map_or_else(|_| Vec::new(), |event| roots.lost(event));
        // macOS says who was too slow: this reader or itself.
        let dropped = event.as_ref().ok().filter(|event| event.need_rescan());
        let dropped = dropped.map(|event| event.info().unwrap_or("not told why").to_owned());
        let path = event
            .as_ref()
            .ok()
            .map(|event| event.paths.first().cloned());
        // Whoever reads the new revision finds what changed with it.
        let mut changes = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(scopes) = record_change(event, &roots, &self.revision, &self.healthy) {
            let wide = [StatusScope::Everywhere, StatusScope::Unknown];
            if wide.iter().any(|scope| scopes.contains(scope)) {
                changes.reason = Some(match (path, dropped) {
                    (Some(path), Some(why)) => {
                        format!("the system dropped changes in {path:?} ({why})")
                    }
                    (Some(path), None) => {
                        format!("a change that may count for all: {path:?}")
                    }
                    (None, _) => "the watch failed".to_owned(),
                });
            }
            changes.note(scopes);
            changes.lost.extend(lost);
        }
    }
}

/// Leaves out what no root is concerned by, at a small part of what the reader
/// needs to say so. Where worktrees share a watched folder, that is each file of
/// a new one until it is a root too, tens of thousands at once.
struct NoticeSieve {
    watched: Arc<RwLock<Option<Arc<RootIndex>>>>,
    /// A folder that is in none of these roots. The next notice is mostly about
    /// a file beside the last one.
    elsewhere: Option<(Arc<RootIndex>, PathBuf)>,
}

impl NoticeSieve {
    fn keeps(&mut self, notice: &notify::Result<notify::Event>) -> bool {
        let Ok(event) = notice else {
            return true;
        };
        if event.need_rescan() || event.paths.is_empty() {
            return true;
        }
        let roots = {
            let watched = self.watched.read();
            watched.unwrap_or_else(PoisonError::into_inner).clone()
        };
        roots.is_none_or(|roots| event.paths.iter().any(|path| self.concerns(&roots, path)))
    }

    fn concerns(&mut self, roots: &Arc<RootIndex>, path: &Path) -> bool {
        // A short name of Windows (`GWT~1`) hides which folder it is.
        let hidden = path.as_os_str().as_encoded_bytes().contains(&b'~');
        let Some(folder) = path.parent().filter(|_| !hidden) else {
            return true;
        };
        if roots.is_root(path) || roots.above.contains(path) || roots.concerns_finished(path) {
            return true;
        }
        let known = self.elsewhere.as_ref();
        if known.is_some_and(|(of, known)| Arc::ptr_eq(of, roots) && known == folder) {
            return false;
        }
        if folder.ancestors().any(|folder| roots.is_root(folder)) {
            return true;
        }
        // Of finished work only the event store counts, which a file beside
        // this one may be in.
        let in_store = |path: &Path| {
            let mut around = path.ancestors();
            let worktree = around.find(|folder| roots.finished.contains(*folder));
            let place = worktree.and_then(|worktree| path.strip_prefix(worktree).ok());
            place.is_some_and(is_of_the_store)
        };
        if in_store(path) {
            return true;
        }
        if !in_store(folder) {
            self.elsewhere = Some((Arc::clone(roots), folder.to_path_buf()));
        }
        false
    }
}

/// Why every finished worktree is asked again: for the log, because it costs one
/// Git process for each.
fn note_new_start(reason: &str, roots: &WatchRoots) {
    let (worktrees, unclear) = (roots.worktrees.len(), roots.unclear.len());
    tracing::info!(
        reason,
        worktrees,
        unclear,
        "worktree status watch starts anew"
    );
}

/// The paths that no other one contains: a recursive watch covers the rest.
fn outermost<'a>(paths: impl Iterator<Item = &'a Path>) -> Vec<&'a Path> {
    let paths: Vec<_> = paths.collect();
    let known: HashSet<_> = paths.iter().copied().collect();
    let covered = |path: &&Path| path.ancestors().skip(1).any(|above| known.contains(above));
    paths
        .iter()
        .copied()
        .filter(|path| !covered(path))
        .collect()
}

/// The `listed` worktrees that are none of the `roots`, canonical.
fn finished_worktrees(roots: &WatchRoots, listed: &[PathBuf]) -> Vec<PathBuf> {
    let known: HashSet<_> = roots.worktrees.iter().collect();
    let listed = listed.iter().filter(|path| !known.contains(path));
    let there = listed.filter_map(|path| dunce::canonicalize(path).ok());
    let finished: BTreeSet<_> = there.filter(|path| !known.contains(path)).collect();
    finished.into_iter().collect()
}

/// What to watch for the roots at `paths`. Where folders are shared, one that
/// holds many worktrees is watched too, however many of them are `finished`:
/// they cost nothing there. No finished one is watched itself.
fn folders_to_watch_beside(
    paths: &[&Path],
    finished: &[PathBuf],
    shared_from: &[usize],
) -> Option<Vec<PathBuf>> {
    let folders = folders_to_watch(&outermost(paths.iter().copied()), shared_from)?;
    let finished: Vec<_> = finished.iter().map(PathBuf::as_path).collect();
    let all: Vec<_> = paths.iter().chain(&finished).copied().collect();
    let temporary = dunce::canonicalize(std::env::temp_dir()).ok();
    let shared = shared_folders(&all, shared_from.first().copied());
    let shared = shared.into_iter().filter(|folder| {
        // Every program writes to the folder of temporary files.
        !finished.contains(folder) && temporary.as_deref() != Some(*folder)
    });
    let beside: BTreeSet<_> = folders.iter().map(PathBuf::as_path).chain(shared).collect();
    let beside = outermost(beside.into_iter());
    if beside.len() > MAX_SHARED_FOLDERS {
        return Some(folders);
    }
    Some(beside.into_iter().map(Path::to_path_buf).collect())
}

/// What to watch for `paths`; `None` when it would be too much for the system.
fn folders_to_watch(paths: &[&Path], shared_from: &[usize]) -> Option<Vec<PathBuf>> {
    if shared_from.is_empty() {
        return Some(watched_folders(paths, None));
    }
    let watched = shared_from
        .iter()
        .map(|from| watched_folders(paths, Some(*from)))
        .find(|folders| folders.len() <= MAX_SHARED_FOLDERS);
    if watched.is_none() {
        let paths = paths.len();
        tracing::warn!(
            paths,
            "worktrees are spread over too many folders to watch them"
        );
    }
    watched
}

/// `paths`, with a folder in place of those directly in it when there are
/// `shared_from` or more. Nobody's home and no volume is watched as a whole.
fn watched_folders(paths: &[&Path], shared_from: Option<usize>) -> Vec<PathBuf> {
    let shared = shared_folders(paths, shared_from);
    let shared = |parent: &&Path| shared.contains(parent);
    let folders: BTreeSet<_> = paths
        .iter()
        .map(|path| path.parent().filter(shared).unwrap_or(path))
        .collect();
    let folders = outermost(folders.into_iter());
    folders.into_iter().map(Path::to_path_buf).collect()
}

/// The folders with `shared_from` or more of `paths` directly in them.
fn shared_folders<'a>(paths: &[&'a Path], shared_from: Option<usize>) -> BTreeSet<&'a Path> {
    let mut siblings: BTreeMap<&Path, usize> = BTreeMap::new();
    for parent in paths.iter().filter_map(|path| path.parent()) {
        *siblings.entry(parent).or_default() += 1;
    }
    let shared = |(parent, count): &(&Path, usize)| {
        shared_from.is_some_and(|from| *count >= from) && parent.components().count() > 4
    };
    let shared = siblings.into_iter().filter(shared);
    shared.map(|(parent, _)| parent).collect()
}

/// Git discovers its own includes and path interpolation once. Subsequent
/// observations read those small files, including paths that do not yet exist.
struct ExternalGitInputs {
    contexts: Vec<PathBuf>,
    environment: Vec<(OsString, OsString)>,
    files: Vec<FileFingerprint>,
}

impl ExternalGitInputs {
    fn discover(contexts: Vec<PathBuf>, roots: &WatchRoots) -> Result<Self, &'static str> {
        let environment = git_input_environment();
        let repository = contexts.first().ok_or("no repository")?;
        let mut paths = BTreeSet::new();
        let variables = git_input_output(repository, &["var", "-l"]);
        let variables = variables.ok_or("Git does not tell its variables")?;
        let mut global_locations_known = false;
        for line in variables.lines() {
            if let Some((key, value)) = line.split_once('=') {
                global_locations_known |= key == "GIT_CONFIG_GLOBAL";
                if matches!(
                    key,
                    "GIT_CONFIG_SYSTEM"
                        | "GIT_CONFIG_GLOBAL"
                        | "GIT_ATTR_SYSTEM"
                        | "GIT_ATTR_GLOBAL"
                ) {
                    paths.insert(input_path(repository, value));
                }
            }
        }
        // Older Git versions do not expose absent global config locations.
        // Without those paths, later creation could silently invalidate status.
        if !global_locations_known {
            return Err("this Git does not tell where its global settings are");
        }
        if let Some(config_home) = user_config_home() {
            paths.insert(config_home.join("git/ignore"));
        }
        // Branch-name includeIf rules and newly created worktree configs can
        // introduce external inputs even if no previous section named them.
        paths.extend(roots.git_input_files());
        let files = discover_files(&contexts, paths).ok_or("Git does not tell its settings")?;
        let inputs = Self {
            contexts,
            environment,
            files,
        };
        let current = inputs.is_current();
        current
            .then_some(inputs)
            .ok_or("a Git setting changed meanwhile")
    }

    /// Whether these are still the inputs, now of `contexts`. Only what a new
    /// worktree adds is looked up; the others read what they did before.
    fn follow(&mut self, contexts: &[PathBuf], roots: &WatchRoots) -> bool {
        // What a worktree that went kept for itself went with it.
        let linked = roots.common.join("worktrees");
        self.files.retain(|(path, _)| {
            let kept = |git: &PathBuf| *git != roots.common && path.starts_with(git);
            !path.starts_with(&linked) || roots.git.iter().any(kept)
        });
        if !self.is_current() {
            return false;
        }
        if self.contexts == contexts {
            return true;
        }
        let added: Vec<_> = contexts
            .iter()
            .filter(|context| !self.contexts.contains(context))
            .cloned()
            .collect();
        if !added.is_empty() {
            let known: BTreeSet<_> = self.files.iter().map(|(path, _)| path).collect();
            let paths = roots
                .git_input_files()
                .filter(|path| !known.contains(path))
                .collect();
            let Some(mut files) = discover_files(&added, paths) else {
                return false;
            };
            files.retain(|(path, _)| !known.contains(path));
            self.files.extend(files);
        }
        self.contexts = contexts.to_vec();
        self.is_current()
    }

    fn is_current(&self) -> bool {
        self.environment == git_input_environment()
            && self
                .files
                .iter()
                .all(|(path, previous)| file_fingerprint(path) == *previous)
    }
}

/// Whether `place`, seen from a worktree, may be a file outside it.
fn leads_up(place: &Path) -> bool {
    place.components().any(|part| part == Component::ParentDir)
}

/// `path` without a worktree that it only names to leave it, as `one/../ignore`
/// does. The worktrees are canonical, so the folder above is what Git reads.
fn seen_from_outside(path: &Path, worktrees: &HashSet<&Path>) -> PathBuf {
    let named = path.ancestors().find(|folder| worktrees.contains(folder));
    let Some((mut folder, mut place)) =
        named.and_then(|folder| Some((folder, path.strip_prefix(folder).ok()?)))
    else {
        return path.to_path_buf();
    };
    while let (Ok(below), Some(above)) = (place.strip_prefix(".."), folder.parent()) {
        (folder, place) = (above, below);
    }
    folder.join(place)
}

fn user_home() -> Option<PathBuf> {
    let home = gwt_core::env::var_os("HOME").or_else(|| gwt_core::env::var_os("USERPROFILE"));
    home.map(PathBuf::from)
}

/// Where a person's programs keep their settings.
fn user_config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| user_home().map(|home| home.join(".config")))
}

type FileFingerprint = (PathBuf, Option<[u8; 32]>);

/// `paths` and every file the configuration of `contexts` names, as they are.
/// `None` when Git cannot say which, or changed its answer meanwhile.
fn discover_files(
    contexts: &[PathBuf],
    mut paths: BTreeSet<PathBuf>,
) -> Option<Vec<FileFingerprint>> {
    let mut confirmed_paths = paths.clone();
    discover_config_inputs(contexts, &mut paths)?;
    let files = paths
        .iter()
        .map(|path| (path.clone(), file_fingerprint(path)))
        .collect();
    // A config may introduce a new include between the first query and
    // the byte capture. Confirm the dependency graph before trusting it.
    discover_config_inputs(contexts, &mut confirmed_paths)?;
    (paths == confirmed_paths).then_some(files)
}

/// Adds every file that the configuration names for any of `contexts`. Asking
/// Git in each of hundreds of worktrees took a process for each, so what only
/// some of them read is asked by file: their `config.worktree` in `paths`, and
/// what an `includeIf` names, whether its condition holds or not.
fn discover_config_inputs(contexts: &[PathBuf], paths: &mut BTreeSet<PathBuf>) -> Option<()> {
    let repository = contexts.first()?;
    let own = |path: &&PathBuf| {
        path.file_name()
            .is_some_and(|name| name == "config.worktree")
    };
    let mut waiting: Vec<_> = paths.iter().filter(own).cloned().collect();
    let output = git_config_paths(repository, None)?;
    add_config_inputs(&output, repository, contexts, paths, &mut waiting)?;
    let mut asked = HashSet::new();
    while let Some(file) = waiting.pop() {
        // Rules that name each other by ever longer paths are the same files.
        // One file under two names is not: its relative names start elsewhere.
        let folder = file
            .parent()
            .and_then(|folder| dunce::canonicalize(folder).ok());
        let known = folder.zip(file.file_name());
        let known = known.map_or_else(|| file.clone(), |(folder, name)| folder.join(name));
        if !asked.insert(known) || !fs::read(&file).is_ok_and(|text| names_a_file(&text)) {
            continue;
        }
        // Git stops at a file that it cannot parse, in each worktree that uses
        // it. The file itself is an input, so its repair is noticed.
        if let Some(output) = git_config_paths(repository, Some(&file)) {
            add_config_inputs(&output, repository, contexts, paths, &mut waiting)?;
        }
    }
    Some(())
}

/// Whether a setting in `config` can be the path of another file. A name is
/// written out in one piece, in upper or lower case.
fn names_a_file(config: &[u8]) -> bool {
    let config = config.to_ascii_lowercase();
    let names: [&[u8]; 3] = [b"path", b"excludesfile", b"attributesfile"];
    names
        .iter()
        .any(|name| config.windows(name.len()).any(|part| part == *name))
}

fn git_config_paths(repository: &Path, file: Option<&Path>) -> Option<String> {
    // Unlike --list, --get-regexp applies --type=path, so Git expands ~/,
    // ~user/ and %(prefix) paths without a second config parser here.
    let mut arguments = vec!["config"];
    if let Some(file) = file {
        arguments.extend(["--file", file.to_str()?]);
    }
    arguments.extend([
        "--null",
        "--show-origin",
        "--includes",
        "--type=path",
        "--get-regexp",
        ".*",
    ]);
    git_input_output(repository, &arguments)
}

fn add_config_inputs(
    output: &str,
    repository: &Path,
    contexts: &[PathBuf],
    paths: &mut BTreeSet<PathBuf>,
    conditional: &mut Vec<PathBuf>,
) -> Option<()> {
    let mut entries = output.split_terminator('\0');
    while let Some(origin) = entries.next() {
        let entry = entries.next()?;
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        let origin = origin
            .strip_prefix("file:")
            .map(|path| input_path(repository, path));
        if let Some(origin) = &origin {
            paths.insert(origin.clone());
        }
        let condition = key.starts_with("includeif.") && key.ends_with(".path");
        if key == "include.path" || condition {
            // Git refuses a relative one that no file names.
            let folder = origin.as_deref().and_then(Path::parent);
            let path = folder.map_or_else(|| PathBuf::from(value), |folder| folder.join(value));
            if condition {
                conditional.push(path.clone());
            }
            paths.insert(path);
        } else if matches!(key, "core.excludesfile" | "core.attributesfile") {
            for context in contexts {
                paths.insert(input_path(context, value));
            }
        }
    }
    Some(())
}

fn git_input_output(repository: &Path, args: &[&str]) -> Option<String> {
    let output = gwt_core::process::run_git_logged(args, Some(repository))
        .inspect_err(|error| tracing::warn!(%error, "Git did not start to tell its settings"))
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

fn input_path(repository: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        repository.join(path)
    }
}

/// What a file says, or how it cannot be read: one that is a folder, or that
/// this person may not open, says nothing to Git either. It stopped all reuse,
/// and every scan asked for the status of every finished worktree.
fn file_fingerprint(path: &Path) -> Option<[u8; 32]> {
    let name = path.file_name().and_then(|name| name.to_str());
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        // No packed branch is no packed branch, with the file or without it.
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && name == Some("packed-refs") =>
        {
            Vec::new()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            return Some(Sha256::digest(format!("unreadable: {:?}", error.kind())).into())
        }
    };
    let read = match name {
        Some("config" | ".gitconfig" | "gitconfig" | "config.worktree") => status_settings(&bytes),
        Some("packed-refs") => local_packed_branches(&bytes),
        _ => bytes,
    };
    Some(Sha256::digest(read).into())
}

/// Sections of a Git configuration that are no input of
/// `git status --porcelain=v1`: whom to trust, whom to ask, which branch follows
/// which. gwt and Git write them all day, one for every new branch or worktree.
const NO_STATUS_INPUT: [&str; 14] = [
    "alias",
    "branch",
    "color",
    "commit",
    "credential",
    "fetch",
    "gpg",
    "init",
    "pull",
    "push",
    "remote",
    "safe",
    "url",
    "user",
];

/// A Git configuration without the sections in [`NO_STATUS_INPUT`]. What is not
/// certain to be such a section is kept, and so is the address of a remote,
/// which an `includeIf "hasconfig:remote.*.url:…"` can ask for.
fn status_settings(config: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(config.len());
    let (mut unrelated, mut continued, mut address) = (false, false, false);
    for line in config.split_inclusive(|byte| *byte == b'\n') {
        let text = line.trim_ascii();
        // Behind a backslash it may be a section or the rest of a value.
        if text.starts_with(b"[") {
            unrelated = !continued && is_unrelated_section(text);
        }
        address =
            (continued && address) || (text.len() > 3 && text[..3].eq_ignore_ascii_case(b"url"));
        continued = text.ends_with(b"\\");
        if !unrelated || address {
            kept.extend_from_slice(line);
        }
    }
    kept
}

/// Whether `header` is one whole section line, `[name]` or `[name "of it"]`,
/// of a section that says nothing to a status.
fn is_unrelated_section(header: &[u8]) -> bool {
    let brackets = header.iter().filter(|byte| matches!(byte, b'[' | b']'));
    let Some(inside) = header
        .strip_prefix(b"[")
        .and_then(|rest| rest.strip_suffix(b"]"))
        .filter(|_| brackets.count() == 2)
    else {
        return false;
    };
    let end = inside.iter().position(|byte| *byte == b' ');
    let (name, of) = inside.split_at(end.unwrap_or(inside.len()));
    let of = of.trim_ascii();
    let whole = of.is_empty() || (of.len() > 1 && of.starts_with(b"\"") && of.ends_with(b"\""));
    whole
        && NO_STATUS_INPUT
            .iter()
            .any(|known| known.as_bytes().eq_ignore_ascii_case(name))
}

/// The packed tips a worktree can be on. A fetch that drops a remote branch
/// writes the whole file again.
fn local_packed_branches(packed: &[u8]) -> Vec<u8> {
    let lines = packed.split_inclusive(|byte| *byte == b'\n');
    let local = |line: &&[u8]| {
        let mut fields = line.splitn(2, |byte| *byte == b' ').skip(1);
        fields
            .next()
            .is_some_and(|name| name.starts_with(b"refs/heads/"))
    };
    lines.filter(local).flatten().copied().collect()
}

fn git_input_environment() -> Vec<(OsString, OsString)> {
    let mut values: Vec<_> = std::env::vars_os()
        .filter(|(key, _)| {
            let key = key.to_string_lossy();
            key.starts_with("GIT_")
                || matches!(
                    key.as_ref(),
                    "HOME" | "USERPROFILE" | "XDG_CONFIG_HOME" | "GIT_EXEC_PATH"
                )
        })
        .collect();
    values.sort();
    values
}

#[derive(Clone, PartialEq, Eq)]
struct WatchRoots {
    git: Vec<PathBuf>,
    /// The common Git directory, canonical like the others.
    common: PathBuf,
    /// The Git directory of each worktree.
    git_dirs: std::collections::BTreeMap<PathBuf, PathBuf>,
    worktrees: Vec<PathBuf>,
    /// Folders of finished work that are no readable checkout. No verdict on
    /// them is kept.
    unclear: BTreeSet<PathBuf>,
    stamps: Vec<RootStamp>,
}

/// The canonical folder of a checkout and of its Git directory, as far as both
/// can be watched.
fn checkout(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let worktree = dunce::canonicalize(path).ok()?;
    let dot_git = worktree.join(".git");
    let git_dir = if dot_git.is_file() {
        // Usually below common/worktrees/, but an explicit gitdir may
        // live elsewhere and its index must still invalidate status.
        let contents = fs::read_to_string(&dot_git).ok()?;
        let named = contents
            .lines()
            .find_map(|line| line.trim().strip_prefix("gitdir:"))?
            .trim();
        if named.is_empty() {
            return None;
        }
        dunce::canonicalize(worktree.join(named)).ok()?
    } else {
        dunce::canonicalize(&dot_git).ok()?
    };
    let folders = worktree.is_dir() && git_dir.is_dir();
    folders.then_some((worktree, git_dir))
}

impl WatchRoots {
    fn capture(project_root: &Path, worktree_paths: &[PathBuf]) -> Option<Self> {
        // This resolver reads .git/commondir metadata without launching Git.
        let common = gwt_core::repo_hash::repository_common_dir(project_root)?;
        let common = dunce::canonicalize(common).ok()?;
        let mut git = vec![common.clone()];
        let mut git_dirs = std::collections::BTreeMap::new();
        let mut worktrees = Vec::new();
        let mut unclear = BTreeSet::new();
        for path in worktree_paths {
            // Historical Work rows may outlive their local checkout. Every
            // observation retries this path, so its recreation changes the
            // roots and invalidates the cached verdict.
            if matches!(path.try_exists(), Ok(false)) {
                continue;
            }
            // One that cannot be read is asked each time. It says nothing about
            // the others, whose verdicts were all given up for it.
            let Some((worktree, git_dir)) = checkout(path) else {
                unclear.insert(path.clone());
                continue;
            };
            git.push(git_dir.clone());
            git_dirs.insert(worktree.clone(), git_dir);
            worktrees.push(worktree);
        }
        // The command repository may itself be a linked worktree even when
        // no active Work row currently names it. Keep its per-worktree config.
        let project_root = dunce::canonicalize(project_root).ok()?;
        let git_dir = if matches!(project_root.join(".git").try_exists(), Ok(false)) {
            common.clone()
        } else {
            checkout(&project_root)?.1
        };
        git.push(git_dir.clone());
        git_dirs.insert(project_root, git_dir);
        git.sort();
        git.dedup();
        worktrees.sort();
        worktrees.dedup();
        let mut paths = git.iter().chain(&worktrees).cloned().collect::<Vec<_>>();
        paths.sort();
        paths.dedup();
        let stamps = paths
            .into_iter()
            .map(RootStamp::capture)
            .collect::<Option<_>>()?;
        Some(Self {
            git,
            common,
            git_dirs,
            worktrees,
            unclear,
            stamps,
        })
    }

    /// Files of the Git directories that `git status` reads and whose content
    /// every scan compares, whatever the watch says.
    fn git_input_files(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let of_each = self
            .git
            .iter()
            .flat_map(|root| ["HEAD", "config", "config.worktree"].map(|name| root.join(name)));
        let shared = ["packed-refs", "info/exclude", "info/attributes"];
        of_each.chain(shared.map(|name| self.common.join(name)))
    }

    fn index(&self) -> RootIndex {
        let mut linked: HashMap<_, Vec<_>> = self
            .git
            .iter()
            .filter(|git| **git != self.common)
            .map(|git| (git.clone(), Vec::new()))
            .collect();
        for (checkout, git_dir) in &self.git_dirs {
            if let Some(checkouts) = linked.get_mut(git_dir) {
                checkouts.push(checkout.clone());
            }
        }
        let roots = self.git.iter().chain(&self.worktrees);
        let above = roots.flat_map(|root| root.ancestors().skip(1));
        let main = self.git_dirs.iter().filter(|(_, git)| **git == self.common);
        RootIndex {
            common: self.common.clone(),
            main: main.map(|(checkout, _)| checkout.clone()).collect(),
            linked,
            checkouts: self.git_dirs.keys().cloned().collect(),
            worktrees: self.worktrees.iter().cloned().collect(),
            above: above.map(Path::to_path_buf).collect(),
            finished: HashSet::new(),
            above_finished: HashSet::new(),
        }
    }
}

/// The roots by path. A notice is looked up by the folders it is in: a host
/// keeps a thousand worktrees, and one checkout writes thousands of files.
struct RootIndex {
    common: PathBuf,
    /// The checkouts that have it as their own Git directory.
    main: Vec<PathBuf>,
    /// The other Git directories, each with the checkouts that use it.
    linked: HashMap<PathBuf, Vec<PathBuf>>,
    checkouts: HashSet<PathBuf>,
    worktrees: HashSet<PathBuf>,
    /// Every folder that a root is somewhere below.
    above: HashSet<PathBuf>,
    /// `WorkScanInputs::finished`: no status hangs on what happens there.
    finished: HashSet<PathBuf>,
    above_finished: HashSet<PathBuf>,
}

impl RootIndex {
    fn with_finished(mut self, finished: &[PathBuf]) -> Self {
        let above = finished.iter().flat_map(|path| path.ancestors().skip(1));
        self.above_finished = above.map(Path::to_path_buf).collect();
        self.finished = finished.iter().cloned().collect();
        self
    }

    fn concerns_finished(&self, path: &Path) -> bool {
        self.finished.contains(path) || self.above_finished.contains(path)
    }

    fn is_root(&self, path: &Path) -> bool {
        path == self.common || self.linked.contains_key(path) || self.worktrees.contains(path)
    }

    /// The `git status` answers that a change at `path`, which is `relevant`,
    /// can alter. Whatever is not known to be local counts for all of them.
    fn status_scopes(&self, path: &Path) -> Vec<StatusScope> {
        if path == self.common || path == self.common.join("worktrees") || self.above.contains(path)
        {
            return vec![StatusScope::Unknown];
        }
        let worktree = |checkout: &PathBuf| StatusScope::Worktree(checkout.clone());
        let linked: Vec<_> = path
            .ancestors()
            .filter_map(|folder| self.linked.get(folder))
            .flat_map(|checkouts| checkouts.iter().map(worktree))
            .collect();
        if !linked.is_empty() {
            return linked;
        }
        if let Ok(relative) = path.strip_prefix(&self.common) {
            let relative = relative.to_string_lossy().replace('\\', "/");
            if let Some(branch) = relative.strip_prefix("refs/heads/") {
                return vec![StatusScope::Head(branch.to_owned())];
            }
            // The checkout that is the repository itself keeps these here.
            if relative.starts_with("modules/")
                || matches!(relative.as_str(), "HEAD" | "index" | "info/sparse-checkout")
            {
                return self.main.iter().map(worktree).collect();
            }
            // Objects are immutable, and these refs are nobody's checkout. The
            // Git directory of a worktree that is not watched is not either.
            let unrelated = [
                "objects/",
                "logs/",
                "refs/remotes/",
                "refs/tags/",
                "worktrees/",
            ]
            .iter()
            .any(|directory| relative.starts_with(directory))
                || matches!(relative.as_str(), "FETCH_HEAD" | "ORIG_HEAD")
                // Compared by what they say; see `git_input_files`.
                || matches!(
                    relative.as_str(),
                    "config"
                        | "packed-refs"
                        | "packed-refs.new"
                        | "info/exclude"
                        | "info/attributes"
                )
                // What gwt keeps here itself, such as who holds a lock.
                || relative.starts_with("gwt-")
                || relative.starts_with(".gwt-");
            return if unrelated {
                Vec::new()
            } else {
                vec![StatusScope::Everywhere]
            };
        }
        path.ancestors()
            .filter_map(|folder| self.checkouts.get(folder))
            .map(worktree)
            .collect()
    }

    /// The same when anything below the folder `path` may have changed.
    fn rescan_scopes(&self, path: &Path) -> Vec<StatusScope> {
        let below = |folder: &str| path.starts_with(self.common.join(folder));
        if below("objects") || below("refs/remotes") || below("logs") {
            return Vec::new();
        }
        if below("refs") {
            return vec![StatusScope::Unknown];
        }
        self.status_scopes(path)
    }

    /// The roots that `event` took away, with what it says of their parents.
    fn lost(&self, event: &notify::Event) -> Vec<PathBuf> {
        if !takes_away(event) {
            return Vec::new();
        }
        let gone = |path: &&PathBuf| self.is_root(path) || self.above.contains(*path);
        let gone: Vec<_> = event.paths.iter().filter(gone).collect();
        if gone.is_empty() {
            return Vec::new();
        }
        let roots = std::iter::once(&self.common)
            .chain(self.linked.keys())
            .chain(&self.worktrees);
        roots
            .filter(|root| gone.iter().any(|path| root.starts_with(path)))
            .cloned()
            .collect()
    }

    fn relevant(&self, path: &Path) -> bool {
        if self.is_root(path) || self.above.contains(path) {
            return true;
        }
        let in_git = |folder: &Path| folder == self.common || self.linked.contains_key(folder);
        if path.ancestors().any(in_git) {
            // Git status creates and removes index.lock even when its input
            // and final index are unchanged. Atomic updates still notify the
            // destination (index, packed-refs or a ref), which remains relevant.
            return !path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.ends_with(".lock") || name.ends_with(".lock.holder.json")
            });
        }
        let mut worktrees = path
            .ancestors()
            .filter(|folder| self.worktrees.contains(*folder));
        worktrees.any(|root| {
            path.strip_prefix(root).is_ok_and(|relative| {
                !gwt_git::worktree::status_entry_is_gwt_runtime_write(
                    &relative.to_string_lossy().replace('\\', "/"),
                )
            })
        })
    }
}

fn takes_away(event: &notify::Event) -> bool {
    matches!(
        event.kind,
        notify::EventKind::Remove(_)
            | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
    )
}

/// Root replacement can detach a native watch even when its path is unchanged.
#[derive(Clone, PartialEq, Eq)]
struct RootStamp {
    path: PathBuf,
    /// Unix may give the number of a folder that is gone to a new one. Windows
    /// gives a new folder the time of one that just stood at the same path.
    created: Option<SystemTime>,
    /// The volume and the number of the folder on it.
    folder: (u64, u64),
}

impl RootStamp {
    fn capture(path: PathBuf) -> Option<Self> {
        let (metadata, folder) = Self::look(&path)?;
        metadata.is_dir().then(|| Self {
            path,
            created: metadata.created().ok(),
            folder,
        })
    }

    #[cfg(unix)]
    fn look(path: &Path) -> Option<(fs::Metadata, (u64, u64))> {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(path).ok()?;
        let folder = (metadata.dev(), metadata.ino());
        Some((metadata, folder))
    }

    #[cfg(windows)]
    fn look(path: &Path) -> Option<(fs::Metadata, (u64, u64))> {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
            },
        };
        // Opened as `fs::metadata` does it, without a right to anything.
        let folder = fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)
            .ok()?;
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open for the call, which only writes `information`.
        unsafe { GetFileInformationByHandle(HANDLE(folder.as_raw_handle()), &mut information) }
            .ok()?;
        let number =
            (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow);
        let volume = information.dwVolumeSerialNumber.into();
        Some((folder.metadata().ok()?, (volume, number)))
    }
}

/// A folder that cannot be looked at now counts as not watched.
fn stamps_of_folders(folders: Vec<PathBuf>) -> Vec<RootStamp> {
    folders.into_iter().filter_map(RootStamp::capture).collect()
}

fn record_change(
    event: notify::Result<notify::Event>,
    roots: &RootIndex,
    revision: &AtomicU64,
    healthy: &AtomicBool,
) -> Option<Vec<StatusScope>> {
    record_change_where(event, roots, revision, healthy, RESCANS_ARE_LOCAL)
}

fn record_change_where(
    event: notify::Result<notify::Event>,
    roots: &RootIndex,
    revision: &AtomicU64,
    healthy: &AtomicBool,
    rescans_are_local: bool,
) -> Option<Vec<StatusScope>> {
    let unknown = || Some(vec![StatusScope::Unknown]);
    let changed = match event {
        Ok(event) if event.kind.is_access() => None,
        // Windows reports directory timestamp/attribute refreshes caused by
        // read-only Git commands as Modify(Any). Inputs change through file
        // writes or entry create/remove/rename events, which remain relevant.
        Ok(event)
            if event.kind == notify::EventKind::Modify(notify::event::ModifyKind::Any)
                && !event.need_rescan()
                && !event.paths.is_empty()
                && event.paths.iter().all(|path| path.is_dir()) =>
        {
            None
        }
        Ok(event) if event.need_rescan() || event.paths.is_empty() => {
            if event.need_rescan() && rescans_are_local && !event.paths.is_empty() {
                let scopes = event.paths.iter().map(|path| roots.rescan_scopes(path));
                let scopes: Vec<_> = scopes.flatten().collect();
                // A remote branch is no input of a status, but of the merge
                // check, so the scan runs again with the answers it has.
                let relevant = event.paths.iter().any(|path| roots.relevant(path));
                (relevant || !scopes.is_empty()).then_some(scopes)
            } else {
                if event.need_rescan() {
                    healthy.store(false, Ordering::SeqCst);
                }
                unknown()
            }
        }
        Ok(event) => {
            let relevant = event.paths.iter().filter(|path| roots.relevant(path));
            let scopes = relevant
                .map(|path| roots.status_scopes(path))
                .collect::<Vec<_>>();
            (!scopes.is_empty()).then(|| scopes.into_iter().flatten().collect())
        }
        Err(_) => {
            healthy.store(false, Ordering::SeqCst);
            unknown()
        }
    };
    if changed.is_some() {
        revision.fetch_add(1, Ordering::SeqCst);
    }
    changed
}

#[cfg(test)]
mod tests {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };

    use gwt::project_work_events::store_watch::note_listed;
    use gwt_core::test_support::ScopedGwtHome;

    use super::*;

    fn repository(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git/refs/heads")).unwrap();
        fs::write(repo.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(repo.join(".git/refs/heads/main"), "first\n").unwrap();
        dunce::canonicalize(repo).unwrap()
    }

    fn created(path: &Path) -> notify::Result<notify::Event> {
        let created = notify::EventKind::Create(notify::event::CreateKind::File);
        Ok(notify::Event::new(created).add_path(path.to_path_buf()))
    }

    fn wait_for_change(inputs: &WorkScanInputs, previous: u64) -> u64 {
        // test-hygiene: allow-wall-clock-deadline Real OS notify integration must prove delivery; this only bounds a hung probe.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(revision) = inputs
                .current_revision()
                .filter(|revision| *revision != previous)
            {
                return revision;
            }
            assert!(
                // test-hygiene: allow-wall-clock-deadline Real OS delivery liveness bound, not a latency or ordering assertion.
                Instant::now() < deadline,
                "filesystem change did not invalidate the scan"
            );
            thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn unchanged_inputs_reuse_the_revision_without_git() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let mut inputs = WorkScanInputs::default();
        assert_eq!(inputs.current_revision(), None);
        let before = gwt_core::process::thread_git_spawn_count();
        let first = inputs
            .observe_roots(&repo, std::slice::from_ref(&repo))
            .expect("watch repository");
        assert_eq!(
            inputs.observe_roots(&repo, std::slice::from_ref(&repo)),
            Some(first)
        );
        assert_eq!(inputs.current_revision(), Some(first));
        assert_eq!(gwt_core::process::thread_git_spawn_count(), before);
    }

    /// Git stops at a `.git` file of something else above the Workspace Home,
    /// and without its inputs every scan measured all worktrees again.
    #[test]
    fn a_foreign_git_file_above_the_workspace_home_does_not_end_the_reuse() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        fs::write(temp.path().join(".git"), "not a gitfile").unwrap();
        let home = temp.path().join("project");
        fs::create_dir(&home).unwrap();
        let git = |arguments: &[&str]| {
            let status = gwt_core::process::hidden_command("git")
                .args(["--git-dir", "project.git"])
                .args(arguments)
                .current_dir(&home)
                .status();
            assert!(status.unwrap().success(), "{arguments:?}");
        };
        git(&["init", "-q", "--bare"]);
        let identity = ["-c", "user.name=Test", "-c", "user.email=t@example.com"];
        git(&["worktree", "add", "-q", "--orphan", "-b", "main", "main"]);
        let commit = [
            "--work-tree=main",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "a",
        ];
        git(&[&identity[..], &commit].concat());
        let worktrees = [home.join("main")];

        let mut inputs = WorkScanInputs::default();
        let first = inputs.observe(&home, &worktrees);
        assert!(first.is_some());
        assert_eq!(inputs.observe(&home, &worktrees), first);
    }

    #[test]
    fn external_inputs_notice_creation_and_same_size_edits() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("global-config");
        let mut inputs = ExternalGitInputs {
            contexts: Vec::new(),
            environment: git_input_environment(),
            files: vec![(path.clone(), file_fingerprint(&path))],
        };
        assert!(inputs.is_current());
        fs::write(&path, "first").unwrap();
        assert!(
            !inputs.is_current(),
            "an absent global input may be created later"
        );
        inputs.files[0].1 = file_fingerprint(&path);
        assert!(inputs.is_current());
        fs::write(&path, "other").unwrap();
        assert!(
            !inputs.is_current(),
            "same-size content edits must invalidate the scan"
        );
        // Git warns about a folder or ignores it, and so does every scan.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(!inputs.is_current());
        inputs.files[0].1 = file_fingerprint(&path);
        assert!(inputs.is_current());
        fs::remove_dir(&path).unwrap();
        assert!(!inputs.is_current());
    }

    /// The watch that saw the verdicts of the others stays when a worktree
    /// comes or goes; one that was away in between is measured again.
    #[test]
    fn a_worktree_that_comes_or_goes_keeps_the_verdicts_of_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let mut inputs = WorkScanInputs::default();
        let mut cache = WorktreeStatusCache::default();
        let mut scan = |worktrees: &[&PathBuf]| {
            let paths: Vec<_> = worktrees.iter().map(|path| (*path).clone()).collect();
            inputs.observe_roots(&repo, &paths).expect("watch");
            inputs.external.get_or_insert_with(|| ExternalGitInputs {
                contexts: Vec::new(),
                environment: Vec::new(),
                files: Vec::new(),
            });
            cache.begin_scan(&inputs, &repo);
            let mut measured = Vec::new();
            for worktree in worktrees {
                let answer = cache.dirty(&inputs, worktree, false, || {
                    measured.push(worktree.file_name().unwrap().to_owned());
                    Ok(false)
                });
                answer.unwrap();
            }
            measured
        };
        assert_eq!(scan(&[&one]), ["one"]);
        assert_eq!(scan(&[&one, &two]), ["two"]);
        assert!(scan(&[&two]).is_empty());
        assert_eq!(scan(&[&one, &two]), ["one"]);

        // A root that was replaced is another one, watched by nobody.
        fs::rename(&two, temp.path().join("old")).unwrap();
        fs::create_dir(&two).unwrap();
        fs::copy(temp.path().join("old/.git"), two.join(".git")).unwrap();
        assert_eq!(scan(&[&one, &two]), ["two"]);
    }

    /// Issue #8121: its own files went with it, and all the others were asked
    /// again because of that.
    #[test]
    fn a_removed_worktree_leaves_the_external_inputs_of_the_others() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let contexts = [repo.clone(), one.clone(), two.clone()];
        let roots = WatchRoots::capture(&repo, &contexts).unwrap();
        let mut inputs = ExternalGitInputs {
            contexts: contexts.to_vec(),
            environment: git_input_environment(),
            files: roots
                .git_input_files()
                .map(|path| (path.clone(), file_fingerprint(&path)))
                .collect(),
        };
        assert!(inputs.follow(&contexts, &roots));

        fs::remove_dir_all(repo.join(".git/worktrees/two")).unwrap();
        fs::remove_dir_all(&two).unwrap();
        let contexts = [repo.clone(), one];
        let roots = WatchRoots::capture(&repo, &contexts).unwrap();
        assert!(inputs.follow(&contexts, &roots));

        // The ones that stay still count.
        fs::write(repo.join(".git/worktrees/one/config.worktree"), "[a]\n").unwrap();
        assert!(!inputs.follow(&contexts, &roots));
    }

    #[test]
    fn a_new_branch_or_a_pruned_remote_is_no_input_of_a_status() {
        let config = b"[core]\n\tbare = false\n[branch \"work/one\"]\n\tremote = origin\n\tmerge = refs/heads/work/one\n[submodule \"x\"]\n\tignore = all\n";
        let without = b"[core]\n\tbare = false\n[submodule \"x\"]\n\tignore = all\n";
        assert_eq!(status_settings(config), without);
        // Whatever may be something else stays.
        for unclear in [
            &b"[branch \"a\"] [core]\n\tbare = true\n"[..],
            b"[branch.a]\n\tremote = b\n",
            b"[include]\n\tpath = other\n",
            b"[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n",
            b"[core]\n\tpager = a \\\n[branch \"a\"]\n\tx = y\n",
            b"[branch \"a\"] remote = origin\n",
        ] {
            assert_eq!(status_settings(unclear), unclear);
        }
        // An escaped backslash continues nothing, so that is a section.
        for before in [
            "[safe]\n\tdirectory = C:\\\\work\\\\\n",
            "[remote \"a\"]\n\turl = C:\\\\a\\\\\n",
        ] {
            let section = "[core]\n\tautocrlf = input\n";
            let kept = status_settings(format!("{before}{section}").as_bytes());
            assert!(kept.ends_with(section.as_bytes()), "{before}");
        }
        // A folder that is trusted, or another name for the person.
        let personal = b"[safe]\n\tdirectory = /a\n[User]\n\tname = b\n[core]\n\tautocrlf = input\n[url \"a\"]\n\tinsteadOf = b\n";
        assert_eq!(status_settings(personal), b"[core]\n\tautocrlf = input\n");
        // A condition on the address of a remote holds or not by this line.
        let remote = b"[remote \"a\"]\n\tfetch = +a:b\n\turl = https://a\\\n/b\n\tprune = true\n";
        assert_eq!(status_settings(remote), b"\turl = https://a\\\n/b\n");
        let packed = b"# pack-refs with: peeled fully-peeled sorted \naa refs/heads/one\nbb refs/remotes/origin/one\n^cc\ndd refs/tags/v1\n";
        assert_eq!(local_packed_branches(packed), b"aa refs/heads/one\n");
    }

    #[test]
    fn refs_linked_index_and_worktree_edits_invalidate_the_revision() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let linked = temp.path().join("linked");
        fs::create_dir_all(&linked).unwrap();
        let git_dir = repo.join(".git/worktrees/linked");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        fs::write(git_dir.join("commondir"), "../..\n").unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        for path in [
            repo.join(".git/refs/heads/main"),
            git_dir.join("index"),
            linked.join("source.txt"),
        ] {
            let mut inputs = WorkScanInputs::default();
            let revision = inputs
                .observe_roots(&linked, std::slice::from_ref(&linked))
                .expect("watch linked tree");
            fs::write(path, "updated\n").unwrap();
            wait_for_change(&inputs, revision);
        }
    }

    /// Two linked worktrees of `repo`, each on the branch of its own name.
    fn linked_worktrees(root: &Path, repo: &Path) -> [PathBuf; 2] {
        ["one", "two"].map(|name| {
            let worktree = root.join(name);
            fs::create_dir_all(&worktree).unwrap();
            let git_dir = repo.join(".git/worktrees").join(name);
            fs::create_dir_all(&git_dir).unwrap();
            let pointer = format!("gitdir: {}\n", git_dir.display());
            fs::write(worktree.join(".git"), pointer).unwrap();
            fs::write(git_dir.join("commondir"), "../..\n").unwrap();
            fs::write(git_dir.join("HEAD"), format!("ref: refs/heads/{name}\n")).unwrap();
            fs::write(repo.join(".git/refs/heads").join(name), "first\n").unwrap();
            dunce::canonicalize(worktree).unwrap()
        })
    }

    /// `work-history-intake` FR-005f: the operating system itself tells of what
    /// is written to an event store, also in folders that were not there before.
    #[test]
    fn the_watch_tells_the_intake_what_moved_in_an_event_store() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let mut inputs = WorkScanInputs::default();
        let stores = |inputs: &WorkScanInputs| Arc::clone(&inputs.stores.as_ref().unwrap().0);
        inputs
            .observe_roots(&repo, std::slice::from_ref(&one))
            .expect("watch worktrees");
        let first = stores(&inputs);
        let told = |write: &dyn Fn()| {
            let before = first.position().expect("the watch goes on");
            write();
            // test-hygiene: allow-wall-clock-deadline Real OS notify integration must prove delivery; this only bounds a hung probe.
            let deadline = Instant::now() + Duration::from_secs(60);
            while first.position().expect("the watch goes on") == before {
                // test-hygiene: allow-wall-clock-deadline Real OS delivery liveness bound, not a latency or ordering assertion.
                assert!(Instant::now() < deadline, "the write was not told");
                thread::sleep(Duration::from_millis(100));
            }
            // What belongs to the same write may still come.
            thread::sleep(Duration::from_millis(500));
        };
        let write = |worktree: &Path, place: &str| {
            let path = worktree.join(place);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "{}\n").unwrap();
        };
        told(&|| write(&one, ".gwt/work/events/0a/0a.jsonl"));
        told(&|| write(&one, ".gwt/work/events/0a/0b.jsonl"));
        told(&|| write(&one, ".gwt/work/events.jsonl"));
        told(&|| fs::remove_file(one.join(".gwt/work/events/0a/0b.jsonl")).unwrap());

        // A worktree that came later is watched by the same watch.
        inputs
            .observe_roots(&repo, &[one.clone(), two.clone()])
            .expect("follow the new worktree");
        assert!(Arc::ptr_eq(&first, &stores(&inputs)));
        told(&|| write(&two, ".gwt/work/events/0a/0a.jsonl"));

        // A watch that ended vouches for nothing, and a new one starts empty.
        inputs.clear();
        assert_eq!(first.position(), None);
        inputs
            .observe_roots(&repo, &[one, two])
            .expect("watch again");
        assert!(stores(&inputs).position().is_some());
        assert!(first.position().is_none());
    }

    /// Issue #8631: on a busy host a third of the worktrees was of finished
    /// work. Nobody watched them, so every pass of the intake looked at them.
    #[test]
    fn a_worktree_of_finished_work_is_told_of_where_a_watch_covers_it() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let apart = temp.path().join("apart");
        let below = one.join("homes/below");
        for finished in [&apart, &below] {
            fs::create_dir_all(finished).unwrap();
        }
        let apart = dunce::canonicalize(apart).unwrap();
        let below = dunce::canonicalize(below).unwrap();
        let list = |paths: &[&PathBuf]| {
            let paths: Vec<_> = paths.iter().map(|path| (*path).clone()).collect();
            note_listed(&repo, paths.into_iter());
        };
        list(&[&one, &apart, &below]);
        let mut inputs = WorkScanInputs::default();
        let first = std::slice::from_ref(&one);
        let revision = inputs.observe_roots(&repo, first).expect("watch");
        let stores = Arc::clone(&inputs.stores.as_ref().unwrap().0);
        let change = |path: &Path| stores.newest_change(path);
        assert_eq!(change(&apart), None, "no watch begins for it");
        let covered = change(&below).expect("covered by the watch of `one`");
        assert_eq!(inputs.roots.as_ref().unwrap().worktrees, first);
        assert_eq!(inputs.observe_roots(&repo, first), Some(revision));
        assert_eq!(change(&below), Some(covered));

        // A new worktree says nothing about those that stay.
        inputs
            .observe_roots(&repo, &[one.clone(), two.clone()])
            .expect("follow the new worktree");
        assert!(change(&two) > Some(covered));
        assert_eq!(change(&below), Some(covered));

        fs::create_dir_all(below.join(".gwt/work/events/0a")).unwrap();
        // test-hygiene: allow-wall-clock-deadline Real OS notify integration must prove delivery; this only bounds a hung probe.
        let deadline = Instant::now() + Duration::from_secs(60);
        while change(&below) == Some(covered) {
            // test-hygiene: allow-wall-clock-deadline Real OS delivery liveness bound, not a latency or ordering assertion.
            assert!(Instant::now() < deadline, "the write was not told");
            thread::sleep(Duration::from_millis(100));
        }

        // Taken away, and there again: noticed from then on. Where the word of
        // the removal comes only after a look, the next look covers it.
        fs::remove_dir_all(&below).unwrap();
        fs::create_dir_all(&below).unwrap();
        inputs.observe_roots(&repo, &[one.clone(), two.clone()]);
        while change(&below) <= Some(covered) {
            // test-hygiene: allow-wall-clock-deadline Real OS delivery liveness bound, not a latency or ordering assertion.
            assert!(Instant::now() < deadline, "the new folder is not noticed");
            thread::sleep(Duration::from_millis(100));
            inputs.observe_roots(&repo, &[one.clone(), two.clone()]);
        }

        list(&[&one, &two]);
        inputs.observe_roots(&repo, &[one, two]).expect("watch");
        assert_eq!(change(&below), None);
        assert!(inputs.finished.is_empty());
    }

    #[test]
    fn folders_are_shared_with_the_worktrees_of_finished_work() {
        let home = PathBuf::from("/Users/person/code/project");
        let many = |folder: &str, count: usize| -> Vec<_> {
            let folder = home.join(folder);
            (0..count).map(|n| folder.join(format!("n{n}"))).collect()
        };
        let roots = many("work", 20);
        let roots: Vec<_> = roots.iter().map(PathBuf::as_path).collect();
        let beside = |finished: &[PathBuf], shared_from: &[usize]| {
            folders_to_watch_beside(&roots, finished, shared_from).unwrap()
        };
        let shared = [home.join("work")];
        assert_eq!(beside(&[], &[16, 4, 2]), shared);
        assert_eq!(
            beside(&many("", 20), &[16, 4, 2]),
            std::slice::from_ref(&home)
        );
        // A few of them get no watch of their own.
        assert_eq!(beside(&many("other", 3), &[16, 4, 2]), shared);
        // Nor any where each watch costs, or where they would be too many.
        assert_eq!(beside(&many("", 20), &[]).len(), 20);
        let spread: Vec<_> = (0..300).flat_map(|n| many(&format!("s{n}/x"), 2)).collect();
        assert_eq!(beside(&spread, &[16, 4, 2]), shared);

        // The checkout around the common Git directory is as large as the work
        // in it, and it may be somebody's home.
        for checkout in ["/Users/person/code/app", "/Users/person"].map(PathBuf::from) {
            let git = checkout.join(".git");
            let roots = [git.as_path(), roots[0]];
            let finished = [vec![checkout], many("other", 3)].concat();
            let watched = folders_to_watch_beside(&roots, &finished, &[16, 4, 2]);
            assert_eq!(watched.unwrap(), roots);
        }
        let app = PathBuf::from("/Users/person/code/app");
        let within = (0..20).map(|n| app.join(format!("n{n}")));
        let finished: Vec<_> = within.chain([app.clone()]).collect();
        assert_eq!(beside(&finished, &[16, 4, 2]), shared);
        // With these it would be one more than the system is asked for.
        let crowded = (0..MAX_SHARED_FOLDERS).flat_map(|n| many(&format!("s{n}"), 16));
        let crowded: Vec<_> = crowded.collect();
        assert_eq!(beside(&crowded, &[16, 4, 2]), shared);
        let temporary = dunce::canonicalize(std::env::temp_dir()).unwrap();
        let there: Vec<_> = (0..20).map(|n| temporary.join(format!("n{n}"))).collect();
        assert_eq!(beside(&there, &[16, 4, 2]), shared);
    }

    /// macOS: no root is in a folder that is watched for finished work alone.
    #[test]
    fn a_folder_that_was_replaced_is_not_taken_for_the_watched_one() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, _] = linked_worktrees(temp.path(), &repo);
        let shared = temp.path().join("shared");
        fs::create_dir_all(shared.join("done")).unwrap();
        let shared = dunce::canonicalize(shared).unwrap();
        let done = shared.join("done");
        note_listed(&repo, [one.clone(), done.clone()].into_iter());
        let mut inputs = WorkScanInputs::default();
        let roots = std::slice::from_ref(&one);
        inputs.observe_roots(&repo, roots).expect("watch");
        inputs.watching.extend(RootStamp::capture(shared.clone()));
        inputs.observe_roots(&repo, roots).expect("watch");
        let stores = Arc::clone(&inputs.stores.as_ref().unwrap().0);
        assert!(stores.newest_change(&done).is_some());

        fs::rename(&shared, temp.path().join("away")).unwrap();
        fs::create_dir_all(&done).unwrap();
        inputs.observe_roots(&repo, roots).expect("watch");
        assert_eq!(stores.newest_change(&done), None);
        assert!(inputs.finished.is_empty());
    }

    /// Issue #8121: one seat writes to its worktree all day, and every write
    /// asked Git for the status of every finished worktree beside it.
    #[test]
    fn a_change_measures_the_status_of_its_own_worktree_only() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let worktrees = linked_worktrees(temp.path(), &repo);
        let mut inputs = WorkScanInputs::default();
        inputs
            .observe_roots(&repo, &worktrees)
            .expect("watch worktrees");
        let mut cache = WorktreeStatusCache::default();
        let mut scan = |inputs: &WorkScanInputs| {
            cache.begin_scan(inputs, &repo);
            let mut measured = Vec::new();
            for worktree in &worktrees {
                let answer = cache.dirty(inputs, worktree, false, || {
                    measured.push(worktree.file_name().unwrap().to_owned());
                    Ok(false)
                });
                answer.unwrap();
            }
            measured
        };
        assert_eq!(scan(&inputs).len(), 2);
        inputs.external = Some(ExternalGitInputs {
            contexts: Vec::new(),
            environment: Vec::new(),
            files: Vec::new(),
        });
        assert_eq!(scan(&inputs).len(), 2, "the settings were not known before");
        assert!(scan(&inputs).is_empty());

        // As the watch reports it; the tests above prove that it does.
        let notice = |path: PathBuf| {
            let event = notify::Event::new(notify::EventKind::Any).add_path(path);
            let roots = inputs.roots.as_ref().unwrap().index();
            let scopes = record_change(Ok(event), &roots, &inputs.revision, &inputs.healthy);
            inputs.status_changes().note(scopes.unwrap_or_default());
        };
        for (path, measured) in [
            (worktrees[0].join("edit.txt"), "one"),
            (repo.join(".git/worktrees/two/index"), "two"),
            (repo.join(".git/refs/heads/one"), "one"),
        ] {
            notice(path.clone());
            assert_eq!(scan(&inputs), [measured], "{path:?}");
            assert!(scan(&inputs).is_empty(), "{path:?}");
        }
        for path in [
            repo.join(".git/refs/heads/elsewhere"),
            worktrees[1].join(".gwt/work/events/new.jsonl"),
        ] {
            notice(path.clone());
            assert!(scan(&inputs).is_empty(), "{path:?}");
        }
        notice(repo.join(".git/shallow"));
        assert_eq!(scan(&inputs).len(), 2);
        // It is not said what changed, and no worktree shows a change.
        notice(repo.join(".git"));
        assert!(scan(&inputs).is_empty());

        // Another watch cannot vouch for what happened before it.
        fs::write(repo.join(".git/refs/heads/two"), "second\n").unwrap();
        inputs.clear();
        inputs.observe_roots(&repo, &worktrees).unwrap();
        assert_eq!(scan(&inputs), ["two"]);
        let mut settings = |content| {
            let file = repo.join(".git/info/attributes");
            inputs.external = Some(ExternalGitInputs {
                contexts: Vec::new(),
                environment: Vec::new(),
                files: vec![(file, Some([content; 32]))],
            });
            scan(&inputs).len()
        };
        assert_eq!((settings(1), settings(1), settings(2)), (2, 0, 2));
        // A file in one worktree that the settings name for all of them, and a
        // name that is another file in each.
        for (named, asked) in [(&worktrees[..1], 2), (&worktrees[..], 0)] {
            let mut settings = |content| {
                let file = |worktree: &PathBuf| (worktree.join("ignored"), Some([content; 32]));
                inputs.external = Some(ExternalGitInputs {
                    contexts: Vec::new(),
                    environment: Vec::new(),
                    files: named.iter().map(file).collect(),
                });
                scan(&inputs).len()
            };
            settings(3);
            assert_eq!((settings(3), settings(4)), (0, asked), "{named:?}");
        }
    }

    /// FSEvents asks to look a folder through when much changed in it at once,
    /// as a checkout does. The watch goes on, and so do the other verdicts.
    #[test]
    fn a_rescan_of_one_folder_concerns_only_what_is_in_it() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let watched = [one.clone(), two.clone()];
        let roots = WatchRoots::capture(&repo, &watched).unwrap().index();
        let git = repo.join(".git");
        let unknown = || Some(vec![StatusScope::Unknown]);
        let only = |path: &Path| Some(vec![StatusScope::Worktree(path.to_owned())]);
        let (revision, healthy) = (AtomicU64::new(0), AtomicBool::new(true));
        let rescan = |paths: &[PathBuf], local: bool| {
            let mut event =
                notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan);
            event.paths = paths.to_vec();
            record_change_where(Ok(event), &roots, &revision, &healthy, local)
        };
        for (path, scopes) in [
            (one.join("src"), only(&one)),
            (one.join(".gwt/work"), only(&one)),
            (two.clone(), only(&two)),
            (git.join("worktrees/two"), only(&two)),
            (git.join("objects"), Some(Vec::new())),
            (git.join("refs/remotes/origin"), Some(Vec::new())),
            (repo.with_file_name("elsewhere"), None),
            (git.join("refs/heads/work"), unknown()),
            (git.join("refs"), unknown()),
            (git.join("worktrees"), unknown()),
            (git.clone(), unknown()),
            (one.parent().unwrap().to_path_buf(), unknown()),
        ] {
            assert_eq!(
                rescan(std::slice::from_ref(&path), true),
                scopes,
                "{path:?}"
            );
        }
        assert!(healthy.load(Ordering::SeqCst));
        // Without a folder, or where a watch may lack new folders, all counts.
        assert_eq!(rescan(&[], true), unknown());
        assert!(!healthy.swap(true, Ordering::SeqCst));
        assert_eq!(rescan(&[one.join("src")], false), unknown());
        assert!(!healthy.load(Ordering::SeqCst));
    }

    /// macOS started no Git while the worktrees of a busy host were watched, and
    /// every agent start asked Git about each of them.
    #[test]
    fn many_worktrees_in_one_folder_are_one_watched_path() {
        let folder = Path::new("/Users/person/code/project/work");
        let worktrees: Vec<_> = (0..1_200).map(|n| folder.join(format!("n{n}"))).collect();
        let git = PathBuf::from("/Users/person/code/project/project.git");
        let mut roots: Vec<_> = worktrees.iter().map(PathBuf::as_path).collect();
        roots.push(&git);
        assert_eq!(
            watched_folders(&roots, Some(16)),
            [git.clone(), folder.to_path_buf()]
        );
        assert_eq!(watched_folders(&roots, None).len(), 1_201);
        assert_eq!(watched_folders(&roots[1_190..], Some(16)).len(), 11);
        let at_home: Vec<_> = (0..20)
            .map(|n| PathBuf::from(format!("/Users/person/n{n}")))
            .collect();
        let at_home: Vec<_> = at_home.iter().map(PathBuf::as_path).collect();
        assert_eq!(watched_folders(&at_home, Some(16)).len(), 20);

        // Many small folders are taken together too, or not watched at all.
        let spread = |each: usize| -> Vec<_> {
            let folder =
                |n: usize| PathBuf::from(format!("/Users/person/code/project/{}", n / each));
            (0..1_200).map(|n| folder(n).join(n.to_string())).collect()
        };
        let watched = |each: usize, shared_from: &[usize]| {
            let paths = spread(each);
            let paths: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
            folders_to_watch(&paths, shared_from).map(|folders| folders.len())
        };
        assert_eq!(watched(8, &[16, 4, 2]), Some(150));
        assert_eq!(watched(2, &[16, 4, 2]), None);
        assert_eq!(watched(2, &[]), Some(1_200));
    }

    /// One folder that is no checkout any more gave up the verdicts on all the
    /// others. It is asked each time, and no whole scan is reused with it.
    #[test]
    fn a_folder_that_is_no_checkout_leaves_the_others_watched() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let own = fs::read_to_string(two.join(".git")).unwrap();
        fs::write(two.join(".git"), "not a gitfile").unwrap();
        let mut inputs = WorkScanInputs::default();
        let mut cache = WorktreeStatusCache::default();
        let mut scan = || {
            let paths = [one.clone(), two.clone()];
            inputs.observe_roots(&repo, &paths).expect("watch");
            inputs.external.get_or_insert_with(|| ExternalGitInputs {
                contexts: Vec::new(),
                environment: Vec::new(),
                files: Vec::new(),
            });
            cache.begin_scan(&inputs, &repo);
            let mut measured = Vec::new();
            for worktree in [&one, &two] {
                let answer = cache.dirty(&inputs, worktree, false, || {
                    measured.push(worktree.file_name().unwrap().to_owned());
                    Ok(false)
                });
                answer.unwrap();
            }
            (measured, cache.is_settled())
        };
        assert_eq!(scan(), (vec!["one".into(), "two".into()], false));
        assert_eq!(scan(), (vec!["two".into()], false));
        fs::write(two.join(".git"), own).unwrap();
        assert_eq!(scan(), (vec!["two".into()], true));
        assert_eq!(scan(), (Vec::new(), true));
    }

    /// What only some worktrees read is found without asking Git in each.
    #[test]
    fn the_inputs_of_every_worktree_are_found_by_file() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let git = |arguments: &[&str], folder: &Path| {
            let status = gwt_core::process::hidden_command("git")
                .args(arguments)
                .current_dir(folder)
                .status();
            assert!(status.unwrap().success(), "{arguments:?}");
        };
        let root = dunce::canonicalize(temp.path()).unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&["init", "-q"], &repo);
        let identity = ["-c", "user.name=Test", "-c", "user.email=t@example.com"];
        let commit = ["commit", "-q", "--allow-empty", "-m", "a"];
        git(&[&identity[..], &commit].concat(), &repo);
        let worktrees: Vec<_> = (0..4).map(|n| root.join(format!("w{n}"))).collect();
        for worktree in &worktrees {
            let name = worktree.to_str().unwrap();
            git(&["worktree", "add", "-q", "--detach", name], &repo);
        }
        git(&["config", "extensions.worktreeConfig", "true"], &repo);
        let ignore = root.join("ignore of one");
        let name = ignore.to_str().unwrap();
        git(
            &["config", "--worktree", "core.excludesFile", name],
            &worktrees[1],
        );
        // A condition that holds nowhere yet, and what that file names.
        fs::write(repo.join(".git/later"), "[include]\n\tpath = deeper\n").unwrap();
        git(&["config", "includeIf.onbranch:next.path", "later"], &repo);
        fs::write(repo.join(".git/deeper"), "[a]\n\tb = c\n").unwrap();

        let mut inputs = WorkScanInputs::default();
        let before = gwt_core::process::thread_git_spawn_count();
        let first = inputs.observe(&repo, &worktrees);
        assert!(first.is_some());
        let asked = gwt_core::process::thread_git_spawn_count() - before;
        assert!(asked <= 9, "{asked}");
        let known: BTreeSet<_> = {
            let files = &inputs.external.as_ref().unwrap().files;
            files.iter().map(|(path, _)| path.clone()).collect()
        };
        let git_dir = repo.join(".git");
        for path in [ignore, git_dir.join("later"), git_dir.join("deeper")] {
            assert!(known.contains(&path), "{path:?}");
        }
        // One file by two names: what it names is beside each of them.
        #[cfg(unix)]
        {
            fs::write(git_dir.join("shared"), "[include]\n\tpath = beside\n").unwrap();
            for folder in ["one", "two"] {
                let folder = git_dir.join(folder);
                fs::create_dir(&folder).unwrap();
                std::os::unix::fs::symlink("../shared", folder.join("rules")).unwrap();
                let condition = format!("includeIf.onbranch:{}.path", folder.display());
                let rules = folder.join("rules");
                git(&["config", &condition, rules.to_str().unwrap()], &repo);
            }
            assert!(inputs.observe(&repo, &worktrees).is_some());
            let files = &inputs.external.as_ref().unwrap().files;
            for path in ["one/beside", "two/beside"].map(|name| git_dir.join(name)) {
                assert!(files.iter().any(|(known, _)| *known == path), "{path:?}");
            }
        }
        // Two rules that never apply name the file they are in, each by a path
        // that is longer than the one it was read by.
        for folder in ["a", "b"] {
            fs::create_dir(repo.join(".git").join(folder)).unwrap();
        }
        let rules = "[includeIf \"onbranch:never\"]\n\tpath = a/../loop\n\tpath = b/../loop\n";
        fs::write(repo.join(".git/loop"), rules).unwrap();
        git(&["config", "includeIf.onbranch:never.path", "loop"], &repo);
        let before = gwt_core::process::thread_git_spawn_count();
        assert!(inputs.observe(&repo, &worktrees).is_some());
        let asked = gwt_core::process::thread_git_spawn_count() - before;
        assert!(asked <= 20, "{asked}");
        // A new branch writes the settings again and is no reason to ask.
        let answers = |inputs: &WorkScanInputs| inputs.status_changes().unknown;
        let before = answers(&inputs);
        git(&["config", "branch.work/new.remote", "origin"], &repo);
        assert!(inputs.observe(&repo, &worktrees).is_some());
        assert_eq!(answers(&inputs), before);
        fs::write(git_dir.join("deeper"), "[a]\n\tb = d\n").unwrap();
        assert!(inputs.observe(&repo, &worktrees).is_some());
        assert!(answers(&inputs) > before);
    }

    /// `../ignore` is no file of each worktree: it is one file beside them, and
    /// a change of it asked Git about none.
    #[test]
    fn a_relative_setting_that_leaves_the_worktrees_counts_for_all() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let linked = linked_worktrees(temp.path(), &repo);
        let repo = dunce::canonicalize(repo).unwrap();
        let mut inputs = WorkScanInputs::default();
        let mut digest = |worktrees: &[&PathBuf], place: &str, content| {
            let paths: Vec<_> = worktrees.iter().map(|path| (*path).clone()).collect();
            inputs.observe_roots(&repo, &paths).expect("watch");
            inputs.external = Some(ExternalGitInputs {
                contexts: Vec::new(),
                environment: Vec::new(),
                files: worktrees
                    .iter()
                    .map(|worktree| (worktree.join(place), Some([content; 32])))
                    .collect(),
            });
            inputs.settings_digest().expect("the settings are known")
        };
        let [one, two] = &linked;
        // The main worktree is scanned as well.
        let (all, fewer) = ([&repo, one, two], [&repo, one]);
        for outside in ["../ignore", "../beside/ignore", "a/../../ignore"] {
            let before = digest(&all, outside, 1);
            assert_eq!(digest(&all, outside, 1), before, "{outside}");
            assert_ne!(digest(&all, outside, 2), before, "{outside}");
        }
        // A worktree that comes or goes is no other setting.
        let before = digest(&all, "../ignore", 1);
        assert_eq!(digest(&fewer, "../ignore", 1), before);
        // One of each worktree is still looked at with that worktree.
        assert_eq!(digest(&all, "ignore", 1), digest(&all, "ignore", 2));
    }

    /// A finished worktree that is cleaned up asked for the status of all the
    /// others. One that is only moved away and back is watched again.
    #[test]
    fn a_root_that_goes_takes_only_its_own_verdict_along() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let mut inputs = WorkScanInputs::default();
        let mut cache = WorktreeStatusCache::default();
        let mut scan = |inputs: &mut WorkScanInputs, worktrees: &[&PathBuf]| {
            let paths: Vec<_> = worktrees.iter().map(|path| (*path).clone()).collect();
            inputs.observe_roots(&repo, &paths).expect("watch");
            inputs.external.get_or_insert_with(|| ExternalGitInputs {
                contexts: Vec::new(),
                environment: git_input_environment(),
                files: Vec::new(),
            });
            cache.begin_scan(inputs, &repo);
            let mut measured = Vec::new();
            for worktree in worktrees.iter().filter(|path| path.exists()) {
                let answer = cache.dirty(inputs, worktree, false, || {
                    measured.push(worktree.file_name().unwrap().to_owned());
                    Ok(false)
                });
                answer.unwrap();
            }
            measured
        };
        assert_eq!(scan(&mut inputs, &[&one, &two]), ["one", "two"]);

        let away = temp.path().join("away");
        let before = inputs.current_revision().unwrap();
        fs::rename(&two, &away).unwrap();
        // Windows does not tell that a watched folder itself was moved. Its
        // watch goes along, and tells what happens in it.
        if !cfg!(windows) {
            wait_for_change(&inputs, before);
        }
        fs::write(away.join("edited"), "elsewhere").unwrap();
        wait_for_change(&inputs, before);
        fs::rename(&away, &two).unwrap();
        assert_eq!(scan(&mut inputs, &[&one, &two]), ["two"]);
        // The new watch sees what happens there now.
        let before = inputs.current_revision().unwrap();
        fs::write(two.join("edited"), "again").unwrap();
        wait_for_change(&inputs, before);
        assert_eq!(scan(&mut inputs, &[&one, &two]), ["two"]);

        let before = inputs.current_revision().unwrap();
        fs::remove_dir_all(&two).unwrap();
        wait_for_change(&inputs, before);
        assert!(scan(&mut inputs, &[&one, &two]).is_empty());
        assert!(inputs.current_revision().is_some());
    }

    /// Windows does not tell of it, and may give the new folder the creation
    /// time of the one that stood there: the watch stayed with the old one.
    #[test]
    fn another_folder_in_the_place_of_a_root_is_watched() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let paths = [one, two.clone()];
        let new = temp.path().join("new");
        fs::create_dir(&new).unwrap();
        fs::copy(two.join(".git"), new.join(".git")).unwrap();
        // It does so only sometimes.
        #[cfg(windows)]
        {
            use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
            use windows::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
            };
            let created = fs::metadata(&two).unwrap().created().unwrap();
            let folder = fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(&new)
                .unwrap();
            let times = fs::FileTimes::new().set_created(created);
            folder.set_times(times).unwrap();
        }
        let mut inputs = WorkScanInputs::default();
        inputs.observe_roots(&repo, &paths).expect("watch");

        fs::rename(&two, temp.path().join("away")).unwrap();
        fs::rename(&new, &two).unwrap();
        inputs.observe_roots(&repo, &paths).expect("watch");

        let before = inputs.current_revision().unwrap();
        fs::write(two.join("edited"), "in the new folder").unwrap();
        wait_for_change(&inputs, before);
    }

    #[test]
    fn what_the_sieve_leaves_out_would_say_nothing_to_the_reader() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let paths = linked_worktrees(temp.path(), &repo);
        let root = dunce::canonicalize(temp.path()).unwrap();
        let mut inputs = WorkScanInputs::default();
        inputs.observe_roots(&repo, &paths[..1]).expect("watch");
        // Only what is fed here counts.
        inputs.watchers.clear();
        let (reader, stores) = (inputs.reader(), &inputs.stores.as_ref().unwrap().0);
        let heard = || {
            let revision = inputs.revision.load(Ordering::SeqCst);
            (revision, inputs.status_changes().latest, stores.position())
        };
        let mut sieve = NoticeSieve {
            watched: Arc::clone(&inputs.watched),
            elsewhere: None,
        };
        let mut left_out = Vec::new();
        for name in [
            "",
            "one",
            "one/src/a.rs",
            "one/.gwt/work/events/0a/0a.jsonl",
            "two",
            "two/a",
            "two/b",
            "two/.gwt/work/events/0a/0a.jsonl",
            "two/.gwt/work/events/0a/0b.jsonl",
            "ON~1/src/a.rs",
            "repo",
            "repo/a.rs",
            "repo/.git",
            "repo/.git/index",
            "repo/.git/objects/0a/0a",
            "repo/.git/worktrees/one/HEAD",
            "another",
        ] {
            let removed = notify::EventKind::Remove(notify::event::RemoveKind::Any);
            for kind in [created(&root).unwrap().kind, removed] {
                let notice = notify::Event::new(kind).add_path(root.join(name));
                if sieve.keeps(&Ok(notice.clone())) {
                    continue;
                }
                left_out.push(name);
                let before = heard();
                reader.read(Ok(notice));
                assert_eq!(heard(), before, "{name}");
                assert!(inputs.status_changes().lost.is_empty(), "{name}");
            }
        }
        left_out.dedup();
        let of_two = ["two", "two/a", "two/b"].map(str::to_owned);
        let shards = ["0a", "0b"].map(|name| format!("two/.gwt/work/events/0a/{name}.jsonl"));
        let expected = [
            &of_two[..],
            &shards,
            &["repo/a.rs".to_owned(), "another".to_owned()],
        ];
        assert_eq!(left_out, expected.concat());

        // What is finished concerns the stores alone.
        let index = WatchRoots::capture(&repo, &paths[..1]).unwrap().index();
        let index = index.with_finished(&[root.join("two")]);
        *inputs.watched.write().unwrap() = Some(Arc::new(index));
        for (name, kept) in [
            ("two", true),
            ("two/a", false),
            ("two/.gwt", true),
            ("two/target/a", false),
            ("two/target/b", false),
            ("two/.gwt/notes", false),
            ("two/.gwt/work/events/0a/0b.jsonl", true),
        ] {
            assert_eq!(sieve.keeps(&created(&root.join(name))), kept, "{name}");
            let before = heard();
            reader.read(created(&root.join(name)));
            assert_eq!(heard(), before, "{name}");
        }
        let index = WatchRoots::capture(&repo, &paths[..1]).unwrap().index();
        *inputs.watched.write().unwrap() = Some(Arc::new(index));

        // Once it is a root, nothing below it is left out.
        let first = root.join("two/.gwt/work/events/0a/0b.jsonl");
        assert!(!sieve.keeps(&created(&first)));
        let both = WatchRoots::capture(&repo, &paths).unwrap().index();
        *inputs.watched.write().unwrap() = Some(Arc::new(both));
        assert!(sieve.keeps(&created(&first)));

        assert!(sieve.keeps(&Err(notify::Error::generic("lost"))));
        let dropped = notify::Event::new(notify::EventKind::Other);
        let dropped = dropped.set_flag(notify::event::Flag::Rescan);
        assert!(sieve.keeps(&Ok(dropped.add_path(root.join("another")))));
    }

    /// Issue #8631: `work/a` was cleaned up, `work/a/b` came, and nobody
    /// watched it, because the watch of `work/a` seemed to cover it.
    #[test]
    fn a_worktree_below_one_that_ended_is_watched() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let work = temp.path().join("work");
        let checkout = |at: &str, name: &str| {
            let worktree = work.join(at);
            let git_dir = repo.join(".git/worktrees").join(name);
            fs::create_dir_all(&git_dir).unwrap();
            fs::write(git_dir.join("commondir"), "../..\n").unwrap();
            fs::write(git_dir.join("HEAD"), format!("ref: refs/heads/{name}\n")).unwrap();
            fs::create_dir_all(worktree.join("src")).unwrap();
            let pointer = format!("gitdir: {}\n", git_dir.display());
            fs::write(worktree.join(".git"), pointer).unwrap();
            dunce::canonicalize(worktree).unwrap()
        };
        let mut inputs = WorkScanInputs::default();
        let mut look = |worktrees: &[&PathBuf]| {
            let paths: Vec<_> = worktrees.iter().map(|path| (*path).clone()).collect();
            inputs.observe_roots(&repo, &paths).expect("watch");
            let watched = worktrees.iter().all(|worktree| {
                let mut watching = inputs.watching.iter();
                watching.any(|folder| {
                    worktree.starts_with(&folder.path)
                        && RootStamp::capture(folder.path.clone()).as_ref() == Some(folder)
                })
            });
            assert!(watched, "{worktrees:?}");
            let last = worktrees.last().unwrap();
            let position = inputs.status_changes().latest;
            let noticed = |inputs: &WorkScanInputs| {
                let changes = inputs.status_changes();
                let change = changes.worktrees.get(*last);
                change.is_some_and(|change| *change > position)
            };
            while !noticed(&inputs) {
                let before = inputs.current_revision().unwrap();
                fs::write(last.join("src/edited"), "x").unwrap();
                wait_for_change(&inputs, before);
            }
        };
        let stays = checkout("stays", "stays");
        for between in [true, false] {
            let ended = checkout("a", "ended");
            look(&[&stays, &ended]);
            fs::remove_dir_all(&ended).unwrap();
            if between {
                look(&[&stays]);
            }
            let below = checkout("a/b", "below");
            look(&[&stays, &below]);
            // And the same path again.
            fs::remove_dir_all(&below).unwrap();
            let below = checkout("a/b", "below");
            look(&[&stays, &below]);
            fs::remove_dir_all(work.join("a")).unwrap();
            look(&[&stays]);
        }
    }

    #[test]
    fn a_failed_status_is_asked_again() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let mut inputs = WorkScanInputs::default();
        inputs
            .observe_roots(&repo, std::slice::from_ref(&repo))
            .unwrap();
        inputs.external = Some(ExternalGitInputs {
            contexts: Vec::new(),
            environment: Vec::new(),
            files: Vec::new(),
        });
        let mut cache = WorktreeStatusCache::default();
        let refused = || Err(gwt_core::GwtError::Git("status".to_owned()));
        assert!(cache.dirty(&inputs, &repo, false, refused).is_err());
        assert!(cache.dirty(&inputs, &repo, false, || Ok(true)).unwrap());
        assert!(cache.dirty(&inputs, &repo, false, refused).unwrap());
    }

    #[test]
    fn only_what_git_status_compares_moves_its_answer() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let watched = [repo.clone(), one.clone(), two];
        let roots = WatchRoots::capture(&repo, &watched).unwrap().index();
        let git = repo.join(".git");
        let worktree = |path: &Path| vec![StatusScope::Worktree(path.to_owned())];
        for (path, scopes) in [
            (one.join("src/lib.rs"), worktree(&one)),
            (git.join("worktrees/one/HEAD"), worktree(&one)),
            (repo.join("src/lib.rs"), worktree(&repo)),
            (
                git.join("refs/heads/work/issue-1"),
                vec![StatusScope::Head("work/issue-1".to_owned())],
            ),
            (git.join("objects/ab/cdef"), Vec::new()),
            (git.join("refs/remotes/origin/develop"), Vec::new()),
            (git.join("worktrees/unwatched/index"), Vec::new()),
            // A worktree that goes is nothing to the others.
            (git.join("worktrees/one"), worktree(&one)),
            (one.clone(), worktree(&one)),
            (git.join("worktrees"), vec![StatusScope::Unknown]),
            (git.join("shallow"), vec![StatusScope::Everywhere]),
            // Every scan compares these by what they say.
            (git.join("config"), Vec::new()),
            (git.join("info/exclude"), Vec::new()),
            (git.join("packed-refs"), Vec::new()),
            (git.join("gwt-pm-session.json"), Vec::new()),
            (git.join("info/attributes"), Vec::new()),
            (git.join("index"), worktree(&repo)),
            (git.join("modules/part/HEAD"), worktree(&repo)),
            (git.clone(), vec![StatusScope::Unknown]),
        ] {
            assert_eq!(roots.status_scopes(&path), scopes, "{path:?}");
        }
    }

    #[test]
    fn notifications_ignore_reads_and_runtime_writes_and_reject_errors() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let roots = WatchRoots::capture(&repo, std::slice::from_ref(&repo));
        let roots = roots.unwrap().index();
        let revision = AtomicU64::new(0);
        let healthy = AtomicBool::new(true);
        for event in [
            notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Any))
                .add_path(repo.join(".git/refs/heads")),
            notify::Event::new(notify::EventKind::Access(notify::event::AccessKind::Any))
                .add_path(repo.join("source.txt")),
            notify::Event::new(notify::EventKind::Any)
                .add_path(repo.join(".gwt/work/events/new.jsonl")),
            notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::File))
                .add_path(repo.join(".git/index.lock")),
            notify::Event::new(notify::EventKind::Remove(notify::event::RemoveKind::File))
                .add_path(repo.join(".git/index.lock")),
        ] {
            record_change(Ok(event), &roots, &revision, &healthy);
        }
        assert_eq!(revision.load(Ordering::SeqCst), 0);
        record_change(
            Ok(notify::Event::new(notify::EventKind::Any)
                .add_path(repo.join(".git/refs/heads/main"))),
            &roots,
            &revision,
            &healthy,
        );
        assert_eq!(revision.load(Ordering::SeqCst), 1);
        record_change(
            Ok(
                notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Name(
                    notify::event::RenameMode::Both,
                )))
                .add_path(repo.join(".git/index.lock"))
                .add_path(repo.join(".git/index")),
            ),
            &roots,
            &revision,
            &healthy,
        );
        assert_eq!(revision.load(Ordering::SeqCst), 2);
        record_change(
            Err(notify::Error::generic("lost filesystem notifications")),
            &roots,
            &revision,
            &healthy,
        );
        assert!(!healthy.load(Ordering::SeqCst));
        assert_eq!(revision.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn missing_projected_paths_reuse_until_recreation() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let linked = temp.path().join("linked");
        let mut inputs = WorkScanInputs::default();
        let first = inputs
            .observe_roots(&repo, std::slice::from_ref(&linked))
            .expect("watch repository with an absent projected worktree");
        assert_eq!(
            inputs.observe_roots(&repo, std::slice::from_ref(&linked)),
            Some(first),
            "an unchanged absent projected path must not disable cache reuse"
        );
        assert_eq!(inputs.current_revision(), Some(first));
        fs::create_dir(&linked).unwrap();
        let recovered = inputs
            .observe_roots(&repo, std::slice::from_ref(&linked))
            .expect("watch recreated tree");
        assert_ne!(recovered, first);
        assert_eq!(inputs.observe_roots(&repo, &[linked]), Some(recovered));
        assert_eq!(
            inputs.observe_roots(&temp.path().join("missing"), &[]),
            None
        );
    }
}
