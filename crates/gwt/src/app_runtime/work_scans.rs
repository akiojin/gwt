//! Filesystem inputs for the Workspace background scans.

use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::SystemTime,
};

use notify::Watcher;
use sha2::{Digest, Sha256};

#[derive(Default)]
pub(super) struct WorkScanInputs {
    roots: Option<WatchRoots>,
    watcher: Option<notify::RecommendedWatcher>,
    revision: Arc<AtomicU64>,
    healthy: Arc<AtomicBool>,
    external: Option<ExternalGitInputs>,
    /// What moved since the roots and the external inputs were last taken in.
    changes: Arc<Mutex<StatusChanges>>,
}

/// Which `git status` answers a change can alter, numbered in arrival order.
#[derive(Default)]
struct StatusChanges {
    latest: u64,
    everywhere: u64,
    worktrees: HashMap<PathBuf, u64>,
    /// By branch: a commit moves what the worktrees on it are compared with.
    heads: HashMap<String, u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum StatusScope {
    Everywhere,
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
        let later = |change: Option<&u64>| change.is_some_and(|change| *change > position);
        self.everywhere > position
            || later(self.worktrees.get(worktree))
            || later(head.and_then(|head| self.heads.get(head)))
    }
}

/// The last `git status` verdict of each worktree. One seat at work changes one
/// worktree, and a host keeps hundreds of finished ones (Issue #8121).
#[derive(Default)]
pub(super) struct WorktreeStatusCache(HashMap<PathBuf, StatusVerdict>);

struct StatusVerdict {
    /// The watch it was measured under; another watch numbers changes anew.
    changes: Arc<Mutex<StatusChanges>>,
    position: u64,
    head: Option<String>,
    dirty: bool,
}

impl WorktreeStatusCache {
    pub(super) fn dirty(
        &mut self,
        inputs: &WorkScanInputs,
        worktree: &Path,
        measure: impl FnOnce() -> gwt_core::Result<bool>,
    ) -> gwt_core::Result<bool> {
        // Before the measurement, so that a change during it counts as later.
        let Some((worktree, position)) = inputs.status_position(worktree) else {
            return measure();
        };
        if let Some(known) = self.0.get(&worktree) {
            if Arc::ptr_eq(&known.changes, &inputs.changes)
                && !inputs.status_changes().moved_since(
                    &worktree,
                    known.head.as_deref(),
                    known.position,
                )
            {
                return Ok(known.dirty);
            }
        }
        self.0.remove(&worktree);
        let head = inputs.checked_out_branch(&worktree);
        let dirty = measure()?;
        if let Some(head) = head {
            self.0.insert(
                worktree,
                StatusVerdict {
                    changes: Arc::clone(&inputs.changes),
                    position,
                    head,
                    dirty,
                },
            );
        }
        Ok(dirty)
    }

    /// Forget worktrees that are no longer scanned.
    pub(super) fn retain_watched(&mut self, inputs: &WorkScanInputs) {
        self.0
            .retain(|_, verdict| Arc::ptr_eq(&verdict.changes, &inputs.changes));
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
        let repository = if gwt_core::paths::git_repository_discovery_possible(project_root) {
            dunce::canonicalize(project_root).ok()?
        } else {
            gwt_core::repo_hash::repository_common_dir(project_root)?
        };
        let mut contexts = vec![repository.clone()];
        contexts.extend(
            roots
                .worktrees
                .iter()
                .filter(|path| **path != repository)
                .cloned(),
        );
        if !self
            .external
            .as_ref()
            .is_some_and(|inputs| inputs.contexts == contexts && inputs.is_current())
        {
            let Some(inputs) = ExternalGitInputs::discover(contexts, roots) else {
                self.clear();
                return None;
            };
            self.external = Some(inputs);
            self.revision.fetch_add(1, Ordering::SeqCst);
            self.status_changes().note(vec![StatusScope::Everywhere]);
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

    /// The branch a watched worktree is on; `Some(None)` for a detached one.
    fn checked_out_branch(&self, worktree: &Path) -> Option<Option<String>> {
        let git_dir = self.roots.as_ref()?.git_dirs.get(worktree)?;
        let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
        let Some(reference) = head.trim().strip_prefix("ref:") else {
            return Some(None);
        };
        // A reference elsewhere is not followed, so its verdict is not kept.
        reference
            .trim()
            .strip_prefix("refs/heads/")
            .map(|branch| Some(branch.to_owned()))
    }

    fn observe_roots(&mut self, project_root: &Path, worktree_paths: &[PathBuf]) -> Option<u64> {
        let Some(roots) = WatchRoots::capture(project_root, worktree_paths) else {
            self.clear();
            return None;
        };
        if self.roots.as_ref() != Some(&roots) || self.watcher_revision().is_none() {
            self.clear();
            self.revision.fetch_add(1, Ordering::SeqCst);
            // A late callback from the previous subscription must not poison
            // the replacement watch's health.
            self.healthy = Arc::new(AtomicBool::new(true));
            self.changes = Arc::default();
            let changes = Arc::clone(&self.changes);
            let revision = Arc::clone(&self.revision);
            let healthy = Arc::clone(&self.healthy);
            let watched = roots.clone();
            let watcher = notify::recommended_watcher(move |event| {
                if let Some(scopes) = record_change(event, &watched, &revision, &healthy) {
                    changes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .note(scopes);
                }
            });
            let Ok(mut watcher) = watcher else {
                self.clear();
                return None;
            };
            for stamp in &roots.stamps {
                // A parent recursive watch already covers nested Git dirs.
                if roots
                    .stamps
                    .iter()
                    .any(|other| other.path != stamp.path && stamp.path.starts_with(&other.path))
                {
                    continue;
                }
                if watcher
                    .watch(&stamp.path, notify::RecursiveMode::Recursive)
                    .is_err()
                {
                    self.clear();
                    return None;
                }
            }
            self.roots = Some(roots);
            self.watcher = Some(watcher);
        }
        self.watcher_revision()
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
        (self.watcher.is_some() && self.healthy.load(Ordering::SeqCst)).then_some(revision)
    }

    fn clear(&mut self) {
        self.healthy.store(false, Ordering::SeqCst);
        self.watcher = None;
        self.roots = None;
        self.external = None;
    }
}

/// Git discovers its own includes and path interpolation once. Subsequent
/// observations read those small files, including paths that do not yet exist.
struct ExternalGitInputs {
    contexts: Vec<PathBuf>,
    environment: Vec<(OsString, OsString)>,
    files: Vec<(PathBuf, Option<[u8; 32]>)>,
}

impl ExternalGitInputs {
    fn discover(contexts: Vec<PathBuf>, roots: &WatchRoots) -> Option<Self> {
        let environment = git_input_environment();
        let repository = contexts.first()?;
        let mut paths = BTreeSet::new();
        let variables = git_input_output(repository, &["var", "-l"])?;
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
            return None;
        }
        let home = gwt_core::env::var_os("HOME").or_else(|| gwt_core::env::var_os("USERPROFILE"));
        if let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|home| PathBuf::from(home).join(".config")))
        {
            paths.insert(config_home.join("git/ignore"));
        }
        // Branch-name includeIf rules and newly created worktree configs can
        // introduce external inputs even if no previous section named them.
        for root in &roots.git {
            paths.extend([
                root.join("HEAD"),
                root.join("config"),
                root.join("config.worktree"),
            ]);
        }
        let mut confirmed_paths = paths.clone();
        discover_all_config_inputs(&contexts, &mut paths)?;
        let files = paths
            .iter()
            .map(|path| file_fingerprint(path).map(|fingerprint| (path.clone(), fingerprint)))
            .collect::<Option<_>>()?;
        // A config may introduce a new include between the first query and
        // the byte capture. Confirm the dependency graph before trusting it.
        discover_all_config_inputs(&contexts, &mut confirmed_paths)?;
        if paths != confirmed_paths {
            return None;
        }
        let inputs = Self {
            contexts,
            environment,
            files,
        };
        inputs.is_current().then_some(inputs)
    }

    fn is_current(&self) -> bool {
        self.environment == git_input_environment()
            && self
                .files
                .iter()
                .all(|(path, previous)| file_fingerprint(path).as_ref() == Some(previous))
    }
}

fn discover_all_config_inputs(contexts: &[PathBuf], paths: &mut BTreeSet<PathBuf>) -> Option<()> {
    if discover_config_inputs(contexts.first()?, contexts, paths)? {
        for worktree in contexts.iter().skip(1) {
            discover_config_inputs(worktree, contexts, paths)?;
        }
    }
    Some(())
}

fn discover_config_inputs(
    repository: &Path,
    contexts: &[PathBuf],
    paths: &mut BTreeSet<PathBuf>,
) -> Option<bool> {
    // Unlike --list, --get-regexp applies --type=path, so Git expands ~/,
    // ~user/ and %(prefix) paths without a second config parser here.
    let output = git_input_output(
        repository,
        &[
            "config",
            "--null",
            "--show-origin",
            "--includes",
            "--type=path",
            "--get-regexp",
            ".*",
        ],
    )?;
    let mut entries = output.split_terminator('\0');
    let mut conditional = false;
    while let Some(origin) = entries.next() {
        let entry = entries.next()?;
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        let origin = origin
            .strip_prefix("file:")
            .map(|path| input_path(repository, path));
        if let Some(origin) = &origin {
            paths.insert(origin.clone());
        }
        if key.starts_with("includeif.") || key == "extensions.worktreeconfig" {
            conditional = true;
        }
        if key == "include.path" || (key.starts_with("includeif.") && key.ends_with(".path")) {
            let path = PathBuf::from(value);
            paths.insert(if path.is_absolute() {
                path
            } else {
                origin?.parent()?.join(path)
            });
        } else if matches!(key, "core.excludesfile" | "core.attributesfile") {
            for context in contexts {
                paths.insert(input_path(context, value));
            }
        }
    }
    Some(conditional)
}

fn git_input_output(repository: &Path, args: &[&str]) -> Option<String> {
    let output = gwt_core::process::run_git_logged(args, Some(repository)).ok()?;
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

fn file_fingerprint(path: &Path) -> Option<Option<[u8; 32]>> {
    match fs::read(path) {
        Ok(bytes) => Some(Some(Sha256::digest(bytes).into())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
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
    stamps: Vec<RootStamp>,
}

impl WatchRoots {
    fn capture(project_root: &Path, worktree_paths: &[PathBuf]) -> Option<Self> {
        // This resolver reads .git/commondir metadata without launching Git.
        let common = gwt_core::repo_hash::repository_common_dir(project_root)?;
        let common = dunce::canonicalize(common).ok()?;
        let mut git = vec![common.clone()];
        let mut git_dirs = std::collections::BTreeMap::new();
        let mut worktrees = Vec::new();
        // The command repository may itself be a linked worktree even when
        // no active Work row currently names it. Keep its per-worktree config.
        for (index, path) in worktree_paths
            .iter()
            .map(PathBuf::as_path)
            .chain(std::iter::once(project_root))
            .enumerate()
        {
            let worktree = match dunce::canonicalize(path) {
                Ok(worktree) => worktree,
                // Historical Work rows may outlive their local checkout.
                // Every observation retries this path, so its recreation
                // changes the roots and invalidates the cached verdict.
                Err(error)
                    if index < worktree_paths.len()
                        && error.kind() == std::io::ErrorKind::NotFound =>
                {
                    continue;
                }
                Err(_) => return None,
            };
            let dot_git = worktree.join(".git");
            if dot_git.is_file() {
                // Usually below common/worktrees/, but an explicit gitdir may
                // live elsewhere and its index must still invalidate status.
                let contents = fs::read_to_string(&dot_git).ok()?;
                let gitdir = contents
                    .lines()
                    .find_map(|line| line.trim().strip_prefix("gitdir:"))?
                    .trim();
                if gitdir.is_empty() {
                    return None;
                }
                let gitdir = PathBuf::from(gitdir);
                let gitdir = if gitdir.is_absolute() {
                    gitdir
                } else {
                    worktree.join(gitdir)
                };
                let gitdir = dunce::canonicalize(gitdir).ok()?;
                git_dirs.insert(worktree.clone(), gitdir.clone());
                git.push(gitdir);
            } else {
                git_dirs.insert(worktree.clone(), common.clone());
            }
            if index < worktree_paths.len() {
                worktrees.push(worktree);
            }
        }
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
            stamps,
        })
    }

    /// The `git status` answers that a change at `path`, which is `relevant`,
    /// can alter. Whatever is not known to be local counts for all of them.
    fn status_scopes(&self, path: &Path) -> Vec<StatusScope> {
        if self
            .git
            .iter()
            .chain(&self.worktrees)
            .any(|root| root.starts_with(path))
        {
            return vec![StatusScope::Everywhere];
        }
        let of_worktrees = |found: &dyn Fn(&Path, &Path) -> bool| {
            self.git_dirs
                .iter()
                .filter(|(worktree, git_dir)| found(worktree, git_dir))
                .map(|(worktree, _)| StatusScope::Worktree(worktree.clone()))
                .collect::<Vec<_>>()
        };
        let linked =
            of_worktrees(&|_, git_dir| git_dir != self.common && path.starts_with(git_dir));
        if !linked.is_empty() {
            return linked;
        }
        if let Ok(relative) = path.strip_prefix(&self.common) {
            let relative = relative.to_string_lossy().replace('\\', "/");
            if let Some(branch) = relative.strip_prefix("refs/heads/") {
                return vec![StatusScope::Head(branch.to_owned())];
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
                || relative.starts_with("gwt-worktree-inventory");
            return if unrelated {
                Vec::new()
            } else {
                vec![StatusScope::Everywhere]
            };
        }
        of_worktrees(&|worktree, _| path.starts_with(worktree))
    }

    fn relevant(&self, path: &Path) -> bool {
        if self.git.iter().any(|root| root.starts_with(path)) {
            return true;
        }
        if self.git.iter().any(|root| path.starts_with(root)) {
            // Git status creates and removes index.lock even when its input
            // and final index are unchanged. Atomic updates still notify the
            // destination (index, packed-refs or a ref), which remains relevant.
            return !path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".lock"));
        }
        self.worktrees.iter().any(|root| {
            if root.starts_with(path) {
                return true;
            }
            path.strip_prefix(root).is_ok_and(|relative| {
                !gwt_git::worktree::status_entry_is_gwt_runtime_write(
                    &relative.to_string_lossy().replace('\\', "/"),
                )
            })
        })
    }
}

/// Root replacement can detach a native watch even when its path is unchanged.
#[derive(Clone, PartialEq, Eq)]
struct RootStamp {
    path: PathBuf,
    created: Option<SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl RootStamp {
    fn capture(path: PathBuf) -> Option<Self> {
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_dir() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            path,
            created: metadata.created().ok(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
        })
    }
}

fn record_change(
    event: notify::Result<notify::Event>,
    roots: &WatchRoots,
    revision: &AtomicU64,
    healthy: &AtomicBool,
) -> Option<Vec<StatusScope>> {
    let everywhere = || Some(vec![StatusScope::Everywhere]);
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
        Ok(event) => {
            if event.need_rescan() {
                healthy.store(false, Ordering::SeqCst);
            }
            if matches!(
                event.kind,
                notify::EventKind::Remove(_)
                    | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
            ) && event
                .paths
                .iter()
                .any(|path| roots.stamps.iter().any(|root| root.path.starts_with(path)))
            {
                healthy.store(false, Ordering::SeqCst);
            }
            if event.need_rescan() || event.paths.is_empty() {
                everywhere()
            } else {
                let relevant = event.paths.iter().filter(|path| roots.relevant(path));
                let scopes = relevant
                    .map(|path| roots.status_scopes(path))
                    .collect::<Vec<_>>();
                (!scopes.is_empty()).then(|| scopes.into_iter().flatten().collect())
            }
        }
        Err(_) => {
            healthy.store(false, Ordering::SeqCst);
            everywhere()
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
            files: vec![(path.clone(), file_fingerprint(&path).unwrap())],
        };
        assert!(inputs.is_current());
        fs::write(&path, "first").unwrap();
        assert!(
            !inputs.is_current(),
            "an absent global input may be created later"
        );
        inputs.files[0].1 = file_fingerprint(&path).unwrap();
        assert!(inputs.is_current());
        fs::write(&path, "other").unwrap();
        assert!(
            !inputs.is_current(),
            "same-size content edits must invalidate the scan"
        );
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
            let mut measured = Vec::new();
            for worktree in &worktrees {
                let answer = cache.dirty(inputs, worktree, || {
                    measured.push(worktree.file_name().unwrap().to_owned());
                    Ok(false)
                });
                answer.unwrap();
            }
            measured
        };
        assert_eq!(scan(&inputs).len(), 2);
        assert_eq!(scan(&inputs).len(), 2, "external inputs are not known yet");
        inputs.external = Some(ExternalGitInputs {
            contexts: Vec::new(),
            environment: Vec::new(),
            files: Vec::new(),
        });
        assert_eq!(scan(&inputs).len(), 2);
        assert!(scan(&inputs).is_empty());

        // As the watch reports it; the tests above prove that it does.
        let notice = |path: PathBuf| {
            let event = notify::Event::new(notify::EventKind::Any).add_path(path);
            let roots = inputs.roots.as_ref().unwrap();
            let scopes = record_change(Ok(event), roots, &inputs.revision, &inputs.healthy);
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
        notice(repo.join(".git/config"));
        assert_eq!(scan(&inputs).len(), 2);

        // Another watch cannot vouch for what happened before it.
        inputs.clear();
        inputs.observe_roots(&repo, &worktrees).unwrap();
        assert_eq!(scan(&inputs).len(), 2);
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
        assert!(cache.dirty(&inputs, &repo, refused).is_err());
        assert!(cache.dirty(&inputs, &repo, || Ok(true)).unwrap());
        assert!(cache.dirty(&inputs, &repo, refused).unwrap());
    }

    #[test]
    fn only_what_git_status_compares_moves_its_answer() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let [one, two] = linked_worktrees(temp.path(), &repo);
        let watched = [repo.clone(), one.clone(), two];
        let roots = WatchRoots::capture(&repo, &watched).unwrap();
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
            (git.join("config"), vec![StatusScope::Everywhere]),
            (git.join("info/exclude"), vec![StatusScope::Everywhere]),
            (git.join("packed-refs"), vec![StatusScope::Everywhere]),
            (git.join("index"), vec![StatusScope::Everywhere]),
            (git.clone(), vec![StatusScope::Everywhere]),
        ] {
            assert_eq!(roots.status_scopes(&path), scopes, "{path:?}");
        }
    }

    #[test]
    fn notifications_ignore_reads_and_runtime_writes_and_reject_errors() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let roots = WatchRoots::capture(&repo, std::slice::from_ref(&repo)).unwrap();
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
