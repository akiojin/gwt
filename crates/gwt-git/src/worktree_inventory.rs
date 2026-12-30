//! One worktree inventory per Git common directory, shared by threads and
//! short-lived gwtd processes. Cache failures never turn a listing into empty
//! success, and notification latency cannot hide a completed Git mutation.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, OnceLock, TryLockError,
    },
    time::{Duration, SystemTime},
};

use gwt_core::{
    operation_deadline::{ensure_remaining, NamedFileLock},
    Result,
};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};

use crate::worktree::WorktreeInfo;

type Stamp = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

#[derive(Clone, Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    stamp: Stamp,
    entries: Vec<WorktreeInfo>,
}

/// The administrative `gitdir` files already read, by the stamp they had.
type GitdirTargets = HashMap<PathBuf, ((SystemTime, u64), PathBuf)>;

#[cfg(test)]
thread_local! {
    static GITDIR_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static STAMP_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
struct State {
    gitdirs: GitdirTargets,
    snapshot: Option<Snapshot>,
    watcher: Option<RecommendedWatcher>,
    watching_worktrees: bool,
}

#[derive(Default)]
struct Inventory {
    state: Mutex<State>,
    dirty: Arc<AtomicBool>,
}

static INVENTORIES: OnceLock<Mutex<HashMap<PathBuf, Arc<Inventory>>>> = OnceLock::new();
const SNAPSHOT: &str = "gwt-worktree-inventory-v1.json";

pub(super) fn list(
    repo_path: &Path,
    mut load: impl FnMut() -> Result<Vec<WorktreeInfo>>,
) -> Result<Vec<WorktreeInfo>> {
    ensure_remaining("worktree inventory")?;
    // These variables change Git's repository identity independently of the
    // supplied root. Preserve the original Git behavior without polluting a
    // filesystem-keyed inventory.
    if ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        return load();
    }
    let Some(common) = gwt_core::repo_hash::repository_common_dir(repo_path) else {
        return load();
    };
    let inventory = {
        let mut inventories = INVENTORIES
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        inventories.entry(common.clone()).or_default().clone()
    };
    let mut state = lock_state(&inventory)?;
    watch(&common, &inventory, &mut state);
    if inventory.dirty.swap(false, Ordering::AcqRel) {
        state.snapshot = None;
    }
    let path = common.join(SNAPSHOT);
    // A pre-lock sweep can only save work if there is a snapshot to validate.
    // Absence is just a hint: always check again under the publication lock.
    let may_have_snapshot = state.snapshot.is_some() || path.try_exists().unwrap_or(true);
    if may_have_snapshot {
        let Ok(stamp) = source_stamp(&common, &mut state.gitdirs) else {
            // Without a reliable freshness proof, ask Git instead of serving old data.
            state.snapshot = None;
            return load();
        };
        if let Some(snapshot) = state.snapshot.as_ref().filter(|s| s.stamp == stamp) {
            ensure_remaining("worktree inventory")?;
            return Ok(snapshot.entries.clone());
        }
        if let Some(snapshot) = read_snapshot(&path, &stamp) {
            ensure_remaining("worktree inventory")?;
            let entries = snapshot.entries.clone();
            state.snapshot = Some(snapshot);
            return Ok(entries);
        }
    }
    let lock = match NamedFileLock::acquire_quiet(
        &common.join("gwt-worktree-inventory.lock"),
        "worktree inventory",
    ) {
        Ok(lock) => lock,
        Err(error) => {
            ensure_remaining("worktree inventory")?;
            // Git can list a read-only repository; cache files are optional.
            tracing::debug!(%error, "worktree inventory persistence unavailable");
            return load();
        }
    };
    // Another process may have published while this caller waited for the lock.
    let mut stamp = match source_stamp(&common, &mut state.gitdirs) {
        Ok(stamp) => stamp,
        // This was our first sweep. Keep the same Git fallback on failure.
        Err(_) if !may_have_snapshot => {
            drop(lock);
            ensure_remaining("worktree inventory")?;
            return load();
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(snapshot) = read_snapshot(&path, &stamp) {
        ensure_remaining("worktree inventory")?;
        let entries = snapshot.entries.clone();
        state.snapshot = Some(snapshot);
        return Ok(entries);
    }
    loop {
        ensure_remaining("worktree inventory")?;
        let entries = load()?;
        let after = source_stamp(&common, &mut state.gitdirs)?;
        if stamp != after {
            // Do not associate a listing from before a mutation with the stamp
            // after it. Waiters must observe one complete generation.
            stamp = after;
            continue;
        }
        ensure_remaining("worktree inventory")?;
        let snapshot = Snapshot {
            version: 1,
            stamp,
            entries: entries.clone(),
        };
        if let Err(error) = serde_json::to_vec(&snapshot)
            .map_err(io::Error::other)
            .and_then(|bytes| gwt_core::atomic_file::write_atomic(&path, &bytes))
        {
            tracing::debug!(%error, "worktree inventory snapshot not persisted");
        }
        state.snapshot = Some(snapshot);
        drop(lock);
        ensure_remaining("worktree inventory")?;
        return Ok(entries);
    }
}

fn lock_state(inventory: &Inventory) -> Result<MutexGuard<'_, State>> {
    loop {
        ensure_remaining("worktree inventory")?;
        match inventory.state.try_lock() {
            Ok(state) => return Ok(state),
            Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

fn read_snapshot(path: &Path, stamp: &Stamp) -> Option<Snapshot> {
    let snapshot: Snapshot = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (snapshot.version == 1 && snapshot.stamp == *stamp).then_some(snapshot)
}

fn source_stamp(common: &Path, gitdirs: &mut GitdirTargets) -> io::Result<Stamp> {
    #[cfg(test)]
    STAMP_SCANS.with(|count| count.set(count.get() + 1));
    let stamp_of = |path: &Path| match fs::metadata(path) {
        Ok(metadata) => Ok(Some((metadata.modified()?, metadata.len()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let worktrees = common.join("worktrees");
    let mut paths = vec![
        common.join("HEAD"),
        common.join("config"),
        worktrees.clone(),
    ];
    let mut stamp = Stamp::new();
    match fs::read_dir(&worktrees) {
        Ok(entries) => {
            for entry in entries {
                ensure_remaining("worktree inventory")?;
                let dir = entry?.path();
                paths.extend([dir.join("HEAD"), dir.join("locked")]);
                let gitdir = dir.join("gitdir");
                // The stamp below already trusts mtime and length as proof
                // that a file changed: an unchanged file names the same target.
                let known = stamp_of(&gitdir)?;
                let target = match (known, gitdirs.get(&gitdir)) {
                    (Some(now), Some((seen, target))) if now == *seen => Some(target.clone()),
                    (Some(now), _) => {
                        #[cfg(test)]
                        GITDIR_READS.with(|reads| reads.set(reads.get() + 1));
                        match fs::read_to_string(&gitdir) {
                            Ok(content) => {
                                let target = PathBuf::from(content.trim());
                                let target = if target.is_absolute() {
                                    target
                                } else {
                                    dir.join(target)
                                };
                                gitdirs.insert(gitdir.clone(), (now, target.clone()));
                                Some(target)
                            }
                            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                            Err(error) => return Err(error),
                        }
                    }
                    (None, _) => None,
                };
                paths.extend(target);
                stamp.push((gitdir, known));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    for path in paths {
        let observed = stamp_of(&path)?;
        stamp.push((path, observed));
    }
    stamp.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(stamp)
}

fn watch(common: &Path, inventory: &Inventory, state: &mut State) {
    // Issue #8428: macOS names the real path in its notifications, so a path
    // through a symbolic link would never match them.
    let common = &dunce::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    let worktrees = common.join("worktrees");
    if state.watcher.is_none() {
        let root = common.to_path_buf();
        let dirty = inventory.dirty.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            if invalidates_inventory(&event, &root) {
                dirty.store(true, Ordering::Release);
            }
        });
        if let Ok(mut watcher) = watcher {
            if watcher.watch(common, RecursiveMode::NonRecursive).is_ok() {
                state.watcher = Some(watcher);
            }
        }
    }
    if !worktrees.is_dir() {
        state.watching_worktrees = false;
    } else if !state.watching_worktrees {
        if let Some(watcher) = &mut state.watcher {
            state.watching_worktrees = watcher.watch(&worktrees, RecursiveMode::Recursive).is_ok();
        }
    }
}

fn invalidates_inventory(event: &notify::Result<Event>, root: &Path) -> bool {
    match event {
        // The OS dropped events; the paths it names, if any, are not the changes.
        Ok(event) if event.need_rescan() => true,
        Ok(event) => {
            !matches!(event.kind, EventKind::Access(_))
                && event.paths.iter().any(|path| {
                    path.starts_with(root.join("worktrees"))
                        || path == &root.join("HEAD")
                        || path == &root.join("config")
                })
        }
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_snapshot_only_needs_the_two_scans_around_git() {
        let repo = tempfile::tempdir().unwrap();
        let common = repo.path().join(".git");
        fs::create_dir_all(common.join("worktrees")).unwrap();
        let scans = || STAMP_SCANS.with(std::cell::Cell::get);
        let before = scans();
        list(repo.path(), || {
            assert_eq!(scans() - before, 1, "no cache to validate before locking");
            Ok(Vec::new())
        })
        .unwrap();
        assert_eq!(scans() - before, 2);
        list(repo.path(), || panic!("unchanged listing must be reused")).unwrap();
        assert_eq!(scans() - before, 3);
    }

    /// Every caller pays for the stamp, in a repository with hundreds of
    /// worktrees: an unchanged `gitdir` file is not opened again.
    #[test]
    fn the_stamp_reads_an_unchanged_gitdir_file_once() {
        let common = tempfile::tempdir().unwrap();
        let admin = common.path().join("worktrees").join("feature");
        fs::create_dir_all(&admin).unwrap();
        // An absolute path on every platform, as git writes it.
        let place = |name: &str| common.path().join(name).join(".git");
        let point_to = |name: &str| {
            fs::write(admin.join("gitdir"), format!("{}\n", place(name).display())).unwrap();
        };
        fs::write(admin.join("HEAD"), "ref: refs/heads/feature\n").unwrap();
        point_to("feature");
        let reads = || GITDIR_READS.with(std::cell::Cell::get);
        let mut gitdirs = GitdirTargets::default();
        let before = reads();

        let first = source_stamp(common.path(), &mut gitdirs).unwrap();
        assert_eq!(first, source_stamp(common.path(), &mut gitdirs).unwrap());
        assert_eq!(reads() - before, 1);
        assert_eq!(
            first,
            source_stamp(common.path(), &mut GitdirTargets::default()).unwrap()
        );
        let target = |stamp: &Stamp, name: &str| stamp.iter().any(|(p, _)| *p == place(name));
        assert!(target(&first, "feature"));

        point_to("moved-feature");
        let moved = source_stamp(common.path(), &mut gitdirs).unwrap();
        assert!(target(&moved, "moved-feature"));
        assert!(!target(&moved, "feature"));
    }

    #[test]
    fn dropped_os_events_invalidate_the_inventory() {
        let root = Path::new("/repo/.git");
        let unrelated = Event::new(EventKind::Other).add_path(root.join("objects"));
        assert!(!invalidates_inventory(&Ok(unrelated.clone()), root));
        for event in [Event::new(EventKind::Other), unrelated] {
            let rescan = event.set_flag(notify::event::Flag::Rescan);
            assert!(invalidates_inventory(&Ok(rescan), root));
        }
    }

    #[test]
    fn native_notifications_invalidate_the_inventory() {
        let common = tempfile::tempdir().unwrap();
        notifications_reach(common.path());
    }

    /// Issue #8428: macOS keeps temporary folders behind a symbolic link.
    #[cfg(unix)]
    #[test]
    fn native_notifications_reach_a_repository_behind_a_symbolic_link() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("real")).unwrap();
        let link = folder.path().join("link");
        std::os::unix::fs::symlink(folder.path().join("real"), &link).unwrap();
        notifications_reach(&link);
    }

    fn notifications_reach(common: &Path) {
        let inventory = Inventory::default();
        let mut state = State::default();
        watch(common, &inventory, &mut state);
        fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        // test-hygiene: allow-wall-clock-deadline AC-1 requires observing the real OS notification; this only bounds a stuck integration probe.
        let deadline = std::time::Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
        while !inventory.dirty.load(Ordering::Acquire) {
            assert!(
                // test-hygiene: allow-wall-clock-deadline Native notification delivery has no injectable completion; the shared hang guard detects a stuck probe.
                std::time::Instant::now() < deadline,
                "no native HEAD notification"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        let worktrees = common.join("worktrees");
        fs::create_dir(&worktrees).unwrap();
        fs::create_dir(worktrees.join("linked")).unwrap();
        watch(common, &inventory, &mut state);
        assert!(state.watching_worktrees);
        inventory.dirty.store(false, Ordering::Release);
        fs::write(worktrees.join("linked/locked"), "").unwrap();
        while !inventory.dirty.load(Ordering::Acquire) {
            assert!(
                // test-hygiene: allow-wall-clock-deadline AC-1 also requires recursive native delivery; the guard never asserts notification speed.
                std::time::Instant::now() < deadline,
                "no recursive worktree notification"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
