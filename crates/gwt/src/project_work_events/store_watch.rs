//! Which event stores stood still since they were last looked at
//! (`work-history-intake` FR-005f).
//!
//! An event store is some 256 folders, and a busy host keeps hundreds of
//! worktrees. Asking each folder whether it changed took most of a pass that
//! came only for one new worktree. The worktrees are watched anyway, for what
//! `git status` would say, and whoever watches them tells here what moved.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak},
    time::{Duration, Instant, SystemTime},
};

use notify::{event::ModifyKind, EventKind};

use super::{EVENTS_TREE_DIR, EVENTS_TREE_PATH};

/// A store that stood still this long is looked at all the same, a few in each
/// pass: no watch is trusted for good.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(6 * 60 * 60);
const LOOKED_AT_AGAIN: usize = 8;

/// The watch on the worktrees of one project, for as long as it misses nothing.
#[derive(Default)]
pub struct StoreWatch {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Something may have been missed. Whoever watches starts anew.
    ended: bool,
    /// The number of the newest change.
    latest: u64,
    /// The watched worktrees, canonical, each with its newest change. To come
    /// under the watch counts as one.
    moved: HashMap<PathBuf, u64>,
    /// The folder that is watched at each of them. Windows does not tell when
    /// it is moved away, and another one may take its place.
    folders: HashMap<PathBuf, FolderId>,
    /// Every folder a watched worktree is somewhere below.
    above: HashSet<PathBuf>,
    looked_at: HashMap<String, LookedAt>,
    /// The last change that concerned several stores at once, for the log.
    wide: Option<String>,
}

/// What a pass found in one store.
struct LookedAt {
    /// The newest change before it looked.
    position: u64,
    /// What the history holds of it; `None` where there is no event.
    revision: Option<String>,
    at: Instant,
}

type Watches = HashMap<PathBuf, Weak<StoreWatch>>;

fn watches() -> MutexGuard<'static, Watches> {
    static WATCHES: OnceLock<Mutex<Watches>> = OnceLock::new();
    let watches = WATCHES.get_or_init(Default::default);
    watches.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The worktrees of each project, as Git listed them for its last pass.
fn listed() -> MutexGuard<'static, HashMap<PathBuf, Arc<[PathBuf]>>> {
    static LISTED: OnceLock<Mutex<HashMap<PathBuf, Arc<[PathBuf]>>>> = OnceLock::new();
    let listed = LISTED.get_or_init(Default::default);
    listed.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A pass looks at the stores of `worktrees`. Whoever watches need not know all
/// of them for what it does itself.
pub fn note_listed(project_root: &Path, worktrees: impl Iterator<Item = PathBuf>) {
    listed().insert(project_root.to_path_buf(), worktrees.collect());
}

/// What [`note_listed`] was told last.
pub fn worktrees_listed(project_root: &Path) -> Arc<[PathBuf]> {
    listed().get(project_root).cloned().unwrap_or_default()
}

/// The watch on the worktrees of `project_root`, if there is one.
pub(super) fn of(project_root: &Path) -> Option<Arc<StoreWatch>> {
    watches().get(project_root)?.upgrade()
}

impl StoreWatch {
    /// A new watch, which takes the place of the one before it.
    pub fn begin(project_root: &Path) -> Arc<Self> {
        let watch = Arc::new(Self::default());
        let mut watches = watches();
        watches.retain(|_, watch| watch.strong_count() > 0);
        watches.insert(project_root.to_path_buf(), Arc::downgrade(&watch));
        watch
    }

    /// Nothing it said counts any more.
    pub fn end(&self) {
        let mut state = self.state();
        *state = State {
            ended: true,
            ..State::default()
        };
    }

    /// From now on every change in `added` is noticed; of all worktrees, only
    /// those in `watched` still are. All of them are canonical.
    pub fn cover(&self, added: &[PathBuf], watched: &[PathBuf]) {
        let mut state = self.state();
        state.latest += 1;
        let (latest, stay) = (state.latest, watched.iter().collect::<HashSet<_>>());
        state.moved.retain(|worktree, _| stay.contains(worktree));
        state.folders.retain(|worktree, _| stay.contains(worktree));
        for worktree in added {
            match FolderId::of(worktree) {
                Some(folder) => {
                    state.folders.insert(worktree.clone(), folder);
                    state.moved.insert(worktree.clone(), latest);
                }
                None => {
                    state.moved.remove(worktree);
                }
            }
        }
        let above = state.moved.keys().flat_map(|path| path.ancestors().skip(1));
        state.above = above.map(Path::to_path_buf).collect();
    }

    /// The number of the newest change in `worktree`, canonical; `None` where
    /// changes are not noticed.
    pub fn newest_change(&self, worktree: &Path) -> Option<u64> {
        let state = self.state();
        let newest = state.moved.get(worktree).copied();
        newest.filter(|_| state.stands_in_place(worktree))
    }

    /// What the operating system told. `rescans_are_local` where it names the
    /// folder in which it dropped changes, and goes on watching.
    pub fn note(&self, event: &notify::Result<notify::Event>, rescans_are_local: bool) {
        let Ok(event) = event else {
            return self.end();
        };
        let missed = event.need_rescan();
        if missed && (!rescans_are_local || event.paths.is_empty()) {
            return self.end();
        }
        if event.kind.is_access() && !missed {
            return;
        }
        let mut state = self.state();
        let moved: Vec<_> = if event.paths.is_empty() {
            state.moved.keys().cloned().collect()
        } else {
            let paths = event.paths.iter();
            // Windows calls a folder written to whenever something comes into it.
            let only_written = !missed && is_only_written(event);
            paths
                .filter(|path| !(only_written && state.above.contains(*path)))
                .flat_map(|path| state.stores_at(path))
                .collect()
        };
        if moved.is_empty() {
            return;
        }
        state.latest += 1;
        let latest = state.latest;
        if moved.len() > 1 {
            let (stores, kind) = (moved.len(), event.kind);
            state.wide = Some(format!("{stores} by {kind:?} at {:?}", event.paths));
        }
        for worktree in moved {
            // The watch of a folder that went away says nothing about another one
            // in its place, until that is covered in its turn.
            let gone =
                takes_away(event) && (event.paths.iter()).any(|path| worktree.starts_with(path));
            if gone {
                state.moved.remove(&worktree);
            } else {
                state.moved.insert(worktree, latest);
            }
        }
    }

    /// The newest change so far. What a pass reads after it is as new as that.
    pub fn position(&self) -> Option<u64> {
        let state = self.state();
        (!state.ended).then_some(state.latest)
    }

    /// What the last pass found in a store, if nothing moved in it since.
    pub(super) fn unchanged(&self, name: &str, worktree: &Path) -> Option<Option<String>> {
        let worktree = dunce::canonicalize(worktree).ok()?;
        let state = self.state();
        let looked_at = state.looked_at.get(name)?;
        let stood_still = state.stood_still_since(&worktree, looked_at.position);
        stood_still.then(|| looked_at.revision.clone())
    }

    /// Why [`Self::unchanged`] does not vouch for a store.
    pub(super) fn doubt(&self, name: &str, worktree: &Path) -> &'static str {
        let worktree = dunce::canonicalize(worktree).unwrap_or_default();
        let state = self.state();
        match (state.moved.get(&worktree), state.looked_at.get(name)) {
            _ if state.ended => "the watch ended",
            (None, _) => "not watched",
            (_, None) => "not kept by a pass",
            (Some(moved), Some(looked_at)) if *moved > looked_at.position => "moved",
            _ if !state.stands_in_place(&worktree) => "another folder",
            _ => "not in the history",
        }
    }

    /// The last change that concerned several stores, if one came since this
    /// was asked.
    pub(super) fn take_wide_change(&self) -> Option<String> {
        self.state().wide.take()
    }

    /// A pass that began at `position` found `revision` in a store, and the
    /// history holds all of it.
    pub(super) fn looked_at(
        &self,
        name: &str,
        worktree: &Path,
        position: u64,
        revision: Option<String>,
    ) {
        let Ok(worktree) = dunce::canonicalize(worktree) else {
            return;
        };
        let mut state = self.state();
        // Watched before it was read, and still as it was read.
        if state.stood_still_since(&worktree, position) {
            let looked_at = LookedAt {
                position,
                revision,
                at: Instant::now(),
            };
            state.looked_at.insert(name.to_owned(), looked_at);
        }
    }

    /// Give up what was found longest ago, so that this pass looks at it.
    pub(super) fn look_again(&self) {
        self.look_again_after(LOOK_AGAIN_AFTER);
    }

    fn look_again_after(&self, age: Duration) {
        let mut state = self.state();
        let old = state.looked_at.iter();
        let old = old.filter(|(_, looked_at)| looked_at.at.elapsed() >= age);
        let mut old: Vec<_> = old.map(|(name, at)| (at.at, name.clone())).collect();
        old.sort();
        for (_, name) in old.into_iter().take(LOOKED_AT_AGAIN) {
            state.looked_at.remove(&name);
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn stood_still_since(&self, worktree: &Path, position: u64) -> bool {
        self.moved.get(worktree).is_some_and(|at| *at <= position) && self.stands_in_place(worktree)
    }

    /// Whether the folder there is the one that is watched.
    fn stands_in_place(&self, worktree: &Path) -> bool {
        self.folders.get(worktree) == FolderId::of(worktree).as_ref()
    }

    /// The worktrees whose event store a change at `path` may concern.
    fn stores_at(&self, path: &Path) -> Vec<PathBuf> {
        if self.above.contains(path) {
            let worktrees = self.moved.keys();
            let below = worktrees.filter(|worktree| worktree.starts_with(path));
            return below.cloned().collect();
        }
        let mut around = path.ancestors().peekable();
        while around.next_if(|at| !self.moved.contains_key(*at)).is_some() {}
        if around.peek().is_none() && has_short_name(path) {
            return self.moved.keys().cloned().collect();
        }
        around
            .filter(|folder| self.moved.contains_key(*folder))
            .filter(|folder| path.strip_prefix(folder).is_ok_and(is_of_the_store))
            .map(Path::to_path_buf)
            .collect()
    }
}

fn is_only_written(event: &notify::Event) -> bool {
    matches!(event.kind, EventKind::Modify(kind) if !matches!(kind, ModifyKind::Name(_)))
}

fn takes_away(event: &notify::Event) -> bool {
    matches!(
        event.kind,
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
    )
}

/// Which folder it is that stands at a path.
#[derive(PartialEq, Eq)]
struct FolderId {
    /// Unix may give the number of a folder that is gone to a new one. Windows
    /// gives a new folder the time of one that just stood at the same path.
    created: Option<SystemTime>,
    file: (u64, u64),
}

impl FolderId {
    fn of(folder: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(folder).ok()?;
        Some(Self {
            created: metadata.created().ok(),
            file: Self::file(folder, &metadata)?,
        })
    }

    #[cfg(unix)]
    fn file(_folder: &Path, metadata: &std::fs::Metadata) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }

    #[cfg(windows)]
    fn file(folder: &Path, _metadata: &std::fs::Metadata) -> Option<(u64, u64)> {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_READ_ATTRIBUTES,
            },
        };
        // The right to read the attributes stands in nobody's way.
        let folder = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(folder)
            .ok()?;
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open for the call, which only writes `information`.
        unsafe { GetFileInformationByHandle(HANDLE(folder.as_raw_handle()), &mut information) }
            .ok()?;
        let number =
            u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow);
        Some((information.dwVolumeSerialNumber.into(), number))
    }
}

/// Whether `place` in a worktree is in its event store, or a folder that holds it.
pub fn is_of_the_store(place: &Path) -> bool {
    let store = Path::new(EVENTS_TREE_DIR);
    place.starts_with(store)
        || store.starts_with(place)
        || place == Path::new(EVENTS_TREE_PATH)
        || has_short_name(place)
}

/// Windows may tell a folder by its short name (`GWT~1`), where it was opened
/// by that. What it stands for is not known here.
fn has_short_name(path: &Path) -> bool {
    path.iter().any(|name| {
        let name = name.to_string_lossy();
        let mut ends = name.split('~').skip(1);
        ends.any(|end| end.starts_with(|c: char| c.is_ascii_digit()))
    })
}

#[cfg(test)]
mod tests {
    use notify::{
        event::{AccessKind, CreateKind, Flag, RemoveKind},
        Event,
    };

    use super::*;

    struct Watched {
        temp: tempfile::TempDir,
        watch: Arc<StoreWatch>,
    }

    impl Watched {
        fn new(worktrees: &[&str]) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let watched = Self {
                watch: StoreWatch::begin(temp.path()),
                temp,
            };
            let paths: Vec<_> = worktrees.iter().map(|name| watched.path(name)).collect();
            for path in &paths {
                std::fs::create_dir_all(path).unwrap();
            }
            let paths: Vec<_> = worktrees.iter().map(|name| watched.path(name)).collect();
            watched.watch.cover(&paths, &paths);
            for name in worktrees {
                watched.look(name);
            }
            watched
        }

        fn path(&self, name: &str) -> PathBuf {
            dunce::canonicalize(self.temp.path()).unwrap().join(name)
        }

        fn look(&self, name: &str) {
            let position = self.watch.position().unwrap();
            let revision = Some(format!("{name} 1"));
            let path = self.path(name);
            self.watch.looked_at(name, &path, position, revision);
        }

        fn unchanged(&self, names: &[&str]) -> Vec<bool> {
            let known = |name: &&str| self.watch.unchanged(name, &self.path(name)).is_some();
            names.iter().map(known).collect()
        }

        fn note(&self, kind: EventKind, path: &str) {
            let event = Event::new(kind).add_path(self.path(path));
            self.watch.note(&Ok(event), true);
        }
    }

    const WRITTEN: EventKind = EventKind::Modify(ModifyKind::Any);
    const CREATED: EventKind = EventKind::Create(CreateKind::Any);

    #[test]
    fn only_a_change_that_concerns_the_store_makes_a_pass_look() {
        let concerns = |kind, path: &str| {
            let watched = Watched::new(&["home/a", "home/b"]);
            assert_eq!(watched.unchanged(&["home/a", "home/b"]), [true, true]);
            watched.note(kind, path);
            watched.unchanged(&["home/a", "home/b"])
        };
        for path in [
            "home/a/.gwt/work/events/0a/0a.jsonl",
            "home/a/.gwt/work/events/0a",
            "home/a/.gwt/work/events",
            "home/a/.gwt/work/events.jsonl",
            "home/a/.gwt/work",
            "home/a/.gwt",
            "home/a",
        ] {
            assert_eq!(concerns(CREATED, path), [false, true], "{path}");
            assert_eq!(concerns(WRITTEN, path), [false, true], "{path}");
        }
        assert_eq!(concerns(CREATED, "home"), [false, false]);
        assert_eq!(concerns(WRITTEN, "home"), [true, true]);
        // The short names that Windows keeps for older programs.
        let short = "home/a/GWT~1/work/events/0a/0a.jsonl";
        assert_eq!(concerns(CREATED, short), [false, true]);
        let short = "home/A~1/.gwt/work/events/0a/0a.jsonl";
        assert_eq!(concerns(CREATED, short), [false, false]);
        assert_eq!(concerns(CREATED, "home/a/notes.txt~"), [true, true]);
        for path in [
            "home/a/src/main.rs",
            "home/a/.gwt/work/current.json",
            "home/c/.gwt/work/events/0a/0a.jsonl",
        ] {
            assert_eq!(concerns(CREATED, path), [true, true], "{path}");
        }
        let read = EventKind::Access(AccessKind::Any);
        let shard = "home/a/.gwt/work/events/0a/0a.jsonl";
        assert_eq!(concerns(read, shard), [true, true]);
    }

    #[test]
    fn a_change_during_the_look_is_looked_at_by_the_next_pass() {
        let watched = Watched::new(&["a"]);
        let position = watched.watch.position().unwrap();
        watched.note(CREATED, "a/.gwt/work/events/0a/0a.jsonl");
        let path = watched.path("a");
        watched.watch.looked_at("a", &path, position, None);
        assert_eq!(watched.unchanged(&["a"]), [false]);
        watched.look("a");
        assert_eq!(watched.unchanged(&["a"]), [true]);
    }

    /// Whatever may have been missed is looked at.
    #[test]
    fn a_watch_that_missed_changes_vouches_for_nothing_it_missed() {
        let names = ["home/a", "home/b"];
        let dropped = |path: Option<PathBuf>| {
            let event = Event::new(EventKind::Other).set_flag(Flag::Rescan);
            Ok(path.into_iter().fold(event, Event::add_path))
        };
        let watched = Watched::new(&names);
        let inside = dropped(Some(watched.path("home/a/.gwt")));
        watched.watch.note(&inside, true);
        assert_eq!(watched.unchanged(&names), [false, true]);
        watched
            .watch
            .note(&dropped(Some(watched.path("home"))), true);
        assert_eq!(watched.unchanged(&names), [false, false]);
        assert!(watched.watch.position().is_some());

        for (event, rescans_are_local) in [
            (dropped(None), true),
            (dropped(Some(watched.path("home/a/src"))), false),
            (Err(notify::Error::generic("gone")), true),
        ] {
            let watched = Watched::new(&names);
            watched.watch.note(&event, rescans_are_local);
            assert_eq!(watched.unchanged(&names), [false, false]);
            assert_eq!(watched.watch.position(), None);
        }
    }

    #[test]
    fn a_store_is_vouched_for_only_from_when_its_worktree_is_watched() {
        let watched = Watched::new(&["a"]);
        std::fs::create_dir(watched.path("b")).unwrap();
        watched.look("b");
        assert_eq!(watched.unchanged(&["a", "b"]), [true, false]);
        let position = watched.watch.position().unwrap();
        let both = ["a", "b"].map(|name| watched.path(name));
        watched.watch.cover(&both[1..], &both);
        let path = watched.path("b");
        watched.watch.looked_at("b", &path, position, None);
        assert_eq!(watched.unchanged(&["a", "b"]), [true, false]);
        watched.look("b");
        assert_eq!(watched.unchanged(&["a", "b"]), [true, true]);
        watched.watch.cover(&[], &both[1..]);
        assert_eq!(watched.unchanged(&["a", "b"]), [false, true]);
    }

    /// Where a worktree went away, its watch may have ended with it.
    #[test]
    fn a_worktree_that_went_away_is_vouched_for_once_it_is_watched_again() {
        for gone in ["home/a", "home"] {
            let watched = Watched::new(&["home/a", "other/b"]);
            watched.note(EventKind::Remove(RemoveKind::Any), gone);
            watched.look("home/a");
            assert_eq!(watched.unchanged(&["home/a", "other/b"]), [false, true]);
            let both = ["home/a", "other/b"].map(|name| watched.path(name));
            watched.watch.cover(&both[..1], &both);
            watched.look("home/a");
            assert_eq!(watched.unchanged(&["home/a", "other/b"]), [true, true]);
        }
        // Another folder took its place, and nobody told.
        let watched = Watched::new(&["a"]);
        std::fs::rename(watched.path("a"), watched.path("away")).unwrap();
        assert_eq!(watched.unchanged(&["a"]), [false]);
        std::fs::create_dir(watched.path("new")).unwrap();
        std::fs::rename(watched.path("new"), watched.path("a")).unwrap();
        assert_eq!(watched.unchanged(&["a"]), [false]);
        watched.look("a");
        assert_eq!(watched.unchanged(&["a"]), [false]);

        let watched = Watched::new(&["a"]);
        watched.note(EventKind::Remove(RemoveKind::Any), "a/.gwt/work/events/0a");
        assert_eq!(watched.unchanged(&["a"]), [false]);
        watched.look("a");
        assert_eq!(watched.unchanged(&["a"]), [true]);
    }

    #[test]
    fn a_few_stores_are_looked_at_again_in_each_pass() {
        let names: Vec<_> = (0..20).map(|number| format!("w{number}")).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let watched = Watched::new(&names);
        watched.watch.look_again();
        assert_eq!(watched.unchanged(&names), [true; 20]);
        watched.watch.look_again_after(Duration::ZERO);
        let first = watched.unchanged(&names);
        assert_eq!(first[..LOOKED_AT_AGAIN], [false; LOOKED_AT_AGAIN]);
        assert!(first[LOOKED_AT_AGAIN..].iter().all(|known| *known));
    }

    #[test]
    fn it_says_why_it_does_not_vouch_for_a_store() {
        let watched = Watched::new(&["home/a", "home/b"]);
        let doubt = |name: &str| watched.watch.doubt(name, &watched.path(name));
        assert_eq!(doubt("home/a"), "not in the history");
        assert_eq!(watched.watch.take_wide_change(), None);
        watched.note(CREATED, "home/a/.gwt/work/events/0a");
        assert_eq!(doubt("home/a"), "moved");
        assert_eq!(watched.watch.take_wide_change(), None);
        watched.note(CREATED, "home");
        assert_eq!(doubt("home/b"), "moved");
        let wide = watched.watch.take_wide_change().unwrap();
        assert!(wide.starts_with("2 by Create(Any) at "), "{wide}");
        assert_eq!(watched.watch.take_wide_change(), None);
        std::fs::create_dir(watched.path("c")).unwrap();
        assert_eq!(doubt("c"), "not watched");
        let all = ["c", "home/a", "home/b"].map(|name| watched.path(name));
        watched.watch.cover(&all[..1], &all);
        assert_eq!(doubt("c"), "not kept by a pass");
        watched.look("c");
        std::fs::rename(watched.path("c"), watched.path("away")).unwrap();
        std::fs::create_dir(watched.path("c")).unwrap();
        assert_eq!(doubt("c"), "another folder");
        watched.watch.end();
        assert_eq!(doubt("c"), "the watch ended");
    }

    #[test]
    fn the_watch_of_a_project_is_found_until_it_is_dropped() {
        let temp = tempfile::tempdir().unwrap();
        assert!(of(temp.path()).is_none());
        let first = StoreWatch::begin(temp.path());
        assert!(Arc::ptr_eq(&of(temp.path()).unwrap(), &first));
        let second = StoreWatch::begin(temp.path());
        assert!(Arc::ptr_eq(&of(temp.path()).unwrap(), &second));
        drop(second);
        assert!(of(temp.path()).is_none());
    }
}
