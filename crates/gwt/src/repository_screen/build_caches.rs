//! The build caches on the screen of what can be cleared (SPEC
//! repository-browser-window FR-107 to FR-109, Issue #8807): the `target/` a
//! build with Cargo left in a worktree.
//!
//! Deleting one costs a rebuild, never work, so it can go from a worktree that
//! itself has to stay. It never goes from under somebody who works there.
//! What the screen showed authorizes nothing: `clear` judges everything again
//! under the locks a verification and a launch take.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{agents_in, allowed, canonical, is_bare, is_pm_branch, RunningAgent};
use crate::cli::worktree_gc::{self, GcArtifactAccess, BUILD_ARTIFACT_DIR};
use crate::worktree::removal;

/// The worktrees that have a build cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildCaches {
    pub caches: Vec<BuildCache>,
    /// What is free now where the project is. `None` when nothing tells.
    pub free_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildCache {
    /// The path of the worktree, as the listing of the screen has it.
    pub worktree: String,
    /// Why it stays, as far as one listing tells. `None` is not a promise.
    pub kept: Option<String>,
}

/// What a folder takes on the disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSize {
    pub bytes: u64,
    /// The part of it that is a build cache.
    pub build_cache: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearedCache {
    pub kept: Option<String>,
    pub bytes: u64,
    pub free_bytes: Option<u64>,
}

/// One worktree with something at the place of a build cache.
struct Place {
    listed: String,
    root: PathBuf,
    branch: Option<String>,
    main: bool,
}

impl Place {
    fn cache(&self) -> PathBuf {
        self.root.join(BUILD_ARTIFACT_DIR)
    }
}

/// Who may be at work in the worktrees, read once for all of them.
struct InUse {
    protected: Vec<worktree_gc::ProtectedRoot>,
    live: BTreeMap<PathBuf, String>,
    windows: BTreeSet<PathBuf>,
}

/// The worktrees of the project, and those of them with a build cache.
fn places(project_root: &Path) -> Result<(Vec<PathBuf>, Vec<Place>), String> {
    let git_root = worktree_gc::git_root_for(&canonical(project_root));
    let listed = gwt_git::WorktreeManager::new(&git_root)
        .list()
        .map_err(|error| error.to_string())?;
    let roots = listed.iter().map(|info| canonical(&info.path)).collect();
    let places = listed
        .into_iter()
        .enumerate()
        .filter(|(index, info)| !info.prunable && !(*index == 0 && is_bare(&info.path)))
        .map(|(index, info)| Place {
            listed: info.path.display().to_string(),
            root: canonical(&info.path),
            branch: info.branch,
            main: index == 0,
        })
        .filter(|place| std::fs::symlink_metadata(place.cache()).is_ok())
        .collect();
    Ok((roots, places))
}

fn in_use(project_root: &Path, places: &[&Place]) -> Result<InUse, String> {
    let roots: Vec<PathBuf> = places.iter().map(|place| place.root.clone()).collect();
    Ok(InUse {
        protected: worktree_gc::protected_roots(&canonical(project_root), &roots),
        live: worktree_gc::live_uses(&roots)?,
        windows: removal::saved_window_worktrees(project_root)?,
    })
}

/// Why the build cache of `place` stays, from what is known without asking Git.
fn why_it_stays(
    place: &Place,
    roots: &[PathBuf],
    running: &[RunningAgent],
    in_use: &InUse,
) -> Option<String> {
    let agents = agents_in(running, place.branch.as_deref(), &place.root);
    if place.main {
        return Some("The repository's main folder".to_string());
    }
    if place.branch.as_deref().is_some_and(is_pm_branch) {
        return Some("The PM works from this folder".to_string());
    }
    if in_use
        .protected
        .iter()
        .any(|guard| guard.root == place.root)
    {
        return Some("gwt works from this folder".to_string());
    }
    if !agents.is_empty() {
        let names: Vec<&str> = agents.iter().map(|agent| agent.name.as_str()).collect();
        return Some(format!("In use by {}", names.join(", ")));
    }
    if let Some(reason) = in_use.live.get(&place.root) {
        return Some(reason.clone());
    }
    if in_use.windows.contains(&place.root) {
        return Some("An agent's window is still open for it".to_string());
    }
    if place
        .branch
        .as_deref()
        .is_some_and(gwt_git::is_protected_branch)
    {
        return Some("A shared branch: others build here too".to_string());
    }
    let cache = place.cache();
    if !std::fs::symlink_metadata(&cache).is_ok_and(|metadata| metadata.is_dir()) {
        return Some("Its target is not a folder of its own".to_string());
    }
    if !removal::is_cargo_target(&cache) {
        return Some("Its target folder has no mark of Cargo".to_string());
    }
    if roots.iter().any(|root| root.starts_with(&cache)) {
        return Some("Another worktree is inside it".to_string());
    }
    None
}

/// Whether Git ignores all of the cache and tracks nothing in it.
fn only_a_cache_to_git(root: &Path) -> Result<(), String> {
    let unknown = |error| format!("Git could not tell what is in it: {error}");
    let tracked = worktree_gc::git_stdout(root, &["ls-files", "-z", "--", BUILD_ARTIFACT_DIR])
        .map_err(unknown)?;
    if !tracked.is_empty() {
        return Err("Git tracks files in its target folder".to_string());
    }
    if super::ignored(root, &[BUILD_ARTIFACT_DIR.to_string()])?.is_empty() {
        return Err("Git does not ignore its target folder".to_string());
    }
    Ok(())
}

/// Every worktree with a build cache. One reading of the processes and of the
/// open windows, whatever their count; nothing is measured.
pub fn list(project_root: &Path, running: &[RunningAgent]) -> Result<BuildCaches, String> {
    let (roots, places) = places(project_root)?;
    let in_use = in_use(project_root, &places.iter().collect::<Vec<_>>())?;
    Ok(BuildCaches {
        caches: places
            .iter()
            .map(|place| BuildCache {
                worktree: place.listed.clone(),
                kept: why_it_stays(place, &roots, running, &in_use),
            })
            .collect(),
        free_bytes: free_bytes(project_root),
    })
}

/// Judge the build cache of one worktree and, with `measure`, tell what
/// deleting it frees. Reads only. Fails with the reason it stays.
pub fn check(
    project_root: &Path,
    worktree: &str,
    running: &[RunningAgent],
    measure: bool,
) -> Result<Option<u64>, String> {
    let place = judged(project_root, worktree, running)?;
    Ok(measure.then(|| size_of(&place.cache(), Pace::Gentle).bytes))
}

fn judged(project_root: &Path, worktree: &str, running: &[RunningAgent]) -> Result<Place, String> {
    let (roots, places) = places(project_root)?;
    let place = places
        .into_iter()
        .find(|place| place.listed == worktree)
        .ok_or_else(|| "Its build cache is no longer there".to_string())?;
    let in_use = in_use(project_root, &[&place])?;
    if let Some(reason) = why_it_stays(&place, &roots, running, &in_use) {
        return Err(reason);
    }
    only_a_cache_to_git(&place.root)?;
    Ok(place)
}

/// Delete the build cache of one worktree, or say why it stays. Fails only
/// while clearing is switched off.
pub fn clear(
    project_root: &Path,
    worktree: &str,
    running: &[RunningAgent],
) -> Result<ClearedCache, String> {
    allowed()?;
    let (bytes, kept) = match delete(project_root, worktree, running) {
        Ok(bytes) => (bytes, None),
        Err((bytes, reason)) => (bytes, Some(reason)),
    };
    tracing::info!(
        worktree,
        bytes,
        kept,
        "a build cache was picked for deletion"
    );
    Ok(ClearedCache {
        kept,
        bytes,
        free_bytes: free_bytes(project_root),
    })
}

/// What went, also when a part stayed with the reason.
fn delete(
    project_root: &Path,
    worktree: &str,
    running: &[RunningAgent],
) -> Result<u64, (u64, String)> {
    let stays = |reason: String| (0, reason);
    // Judged before anything is locked, so that a cache which stays disturbs
    // nobody who is about to use it.
    let place = judged(project_root, worktree, running).map_err(stays)?;
    let cache = place.cache();
    // Held until the cache is gone: a verification and a launch wait for them.
    let _verifications_excluded = match worktree_gc::try_lock_gc_build_artifacts(&cache) {
        Ok(GcArtifactAccess::Available(guard)) => guard,
        Ok(GcArtifactAccess::Busy(_)) => {
            return Err(stays("A verification uses it right now".to_string()))
        }
        Err(error) => {
            return Err(stays(format!(
                "Nothing tells whether it is in use: {error}"
            )))
        }
    };
    let _launches_excluded =
        match crate::launch_runtime::exclude_launches_from_worktree(&place.root) {
            Ok(Some(guard)) => guard,
            Ok(None) => return Err(stays("An agent is being started in it".to_string())),
            Err(error) => {
                return Err(stays(format!(
                    "Nothing tells whether it is in use: {error}"
                )))
            }
        };
    let place = judged(project_root, worktree, running).map_err(stays)?;
    let cache = place.cache();
    if cargo_is_building_in(&cache) {
        return Err(stays("A build is running in it".to_string()));
    }
    let before = size_of(&cache, Pace::Full).bytes;
    // It may have been switched off while the size was read.
    allowed().map_err(stays)?;
    match std::fs::remove_dir_all(&cache) {
        Ok(()) => Ok(before),
        Err(error) => {
            let left = size_of(&cache, Pace::Full).bytes;
            Err((
                before.saturating_sub(left),
                format!("A part of it could not be deleted: {error}"),
            ))
        }
    }
}

/// Whether Cargo holds the lock of one of its build directories:
/// `target/<profile>/.cargo-lock`, or one level down for another platform.
/// It finds a build that was started from a folder elsewhere.
fn cargo_is_building_in(cache: &Path) -> bool {
    fn folders(of: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(of)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect()
    }
    let profiles = folders(cache);
    let platforms: Vec<PathBuf> = profiles.iter().flat_map(|folder| folders(folder)).collect();
    std::iter::once(cache.to_path_buf())
        .chain(profiles)
        .chain(platforms)
        .any(|folder| {
            [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"]
                .iter()
                .filter_map(|name| std::fs::File::open(folder.join(name)).ok())
                .any(|lock| {
                    fs2::FileExt::try_lock_exclusive(&lock).is_err_and(|error| {
                        error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                    })
                })
        })
}

fn free_bytes(project_root: &Path) -> Option<u64> {
    fs2::available_space(project_root).ok()
}

/// How fast a folder is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pace {
    /// Mostly resting, for a size that a person only looks at.
    Gentle,
    Full,
}

/// Reading takes at most about a fifth of the time.
const AT_WORK: Duration = Duration::from_millis(10);
const AT_REST: Duration = Duration::from_millis(40);

/// One size is read at a time, however many screens ask.
static READING: Mutex<()> = Mutex::new(());

pub(super) fn size_of_folder(root: &Path) -> FolderSize {
    size_of(root, Pace::Gentle)
}

/// What `folder` takes on the disk, following no links. Cargo gives many files
/// two names: such a file counts once, and only when all its names are in
/// here, since deleting the folder frees nothing otherwise. What cannot be
/// read counts as nothing.
fn size_of(folder: &Path, pace: Pace) -> FolderSize {
    let _one_at_a_time =
        (pace == Pace::Gentle).then(|| READING.lock().unwrap_or_else(PoisonError::into_inner));
    let cache = folder.join(BUILD_ARTIFACT_DIR);
    let mut size = FolderSize::default();
    // Files with more names than one: how many are left to be found.
    let mut linked: HashMap<(u64, u64), u64> = HashMap::new();
    let mut open = vec![(folder.to_path_buf(), false)];
    let mut since = Instant::now();
    while let Some((current, in_cache)) = open.pop() {
        for entry in std::fs::read_dir(&current).into_iter().flatten().flatten() {
            if pace == Pace::Gentle && since.elapsed() >= AT_WORK {
                std::thread::sleep(AT_REST);
                since = Instant::now();
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                let path = entry.path();
                let in_cache = in_cache || (path == cache && removal::is_cargo_target(&path));
                open.push((path, in_cache));
            } else if let Some(bytes) = frees(&metadata, &mut linked) {
                size.bytes += bytes;
                if in_cache {
                    size.build_cache += bytes;
                }
            }
        }
    }
    size
}

#[cfg(unix)]
fn frees(metadata: &std::fs::Metadata, linked: &mut HashMap<(u64, u64), u64>) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;

    if metadata.nlink() > 1 {
        let left = linked
            .entry((metadata.dev(), metadata.ino()))
            .or_insert_with(|| metadata.nlink());
        *left = left.saturating_sub(1);
        if *left > 0 {
            return None;
        }
    }
    Some(metadata.blocks() * 512)
}

#[cfg(not(unix))]
fn frees(metadata: &std::fs::Metadata, _: &mut HashMap<(u64, u64), u64>) -> Option<u64> {
    metadata.is_file().then(|| metadata.len())
}

#[cfg(test)]
mod tests;
