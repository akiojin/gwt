//! Filesystem inputs for the Workspace background scans.

use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, PoisonError, RwLock,
    },
    time::{Duration, Instant, SystemTime},
};

use notify::Watcher;
use sha2::{Digest, Sha256};

/// Watches kept beside the first one before all roots share one again. Each
/// is a thread of its own.
const MAX_ADDED_WATCHES: usize = 16;

#[derive(Default)]
pub(super) struct WorkScanInputs {
    roots: Option<WatchRoots>,
    /// The first covers the roots of its time; every worktree that came later
    /// has its own. Replacing a watch would lose what happens meanwhile, and
    /// with it every verdict taken under it.
    watchers: Vec<notify::RecommendedWatcher>,
    /// `roots` as the callbacks of all watches read them.
    watched: Arc<RwLock<Option<Arc<WatchRoots>>>>,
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

/// How long a verdict counts without a notice. It is long, because a scan looks
/// at every change it is told of; each worktree has its own, so that they do not
/// all fall due in one scan.
fn verdict_lifetime(worktree: &Path) -> Duration {
    const HOUR: u64 = 60 * 60;
    let digest = Sha256::digest(worktree.as_os_str().as_encoded_bytes());
    let spread = u64::from(u16::from_be_bytes([digest[0], digest[1]])) % (6 * HOUR);
    Duration::from_secs(6 * HOUR + spread)
}

struct StatusVerdict {
    /// The watch it was measured under; another watch numbers changes anew.
    changes: Arc<Mutex<StatusChanges>>,
    position: u64,
    head: Option<String>,
    dirty: bool,
    due: Option<Instant>,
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
            if known.due.is_some_and(|due| Instant::now() < due)
                && Arc::ptr_eq(&known.changes, &inputs.changes)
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
            let due = Instant::now().checked_add(verdict_lifetime(&worktree));
            self.0.insert(
                worktree,
                StatusVerdict {
                    changes: Arc::clone(&inputs.changes),
                    position,
                    head,
                    dirty,
                    due,
                },
            );
        }
        Ok(dirty)
    }

    /// Forget worktrees that are no longer scanned.
    pub(super) fn retain_watched(&mut self, inputs: &WorkScanInputs) {
        let watched = |worktree: &PathBuf| {
            let roots = inputs.roots.as_ref();
            roots.is_some_and(|roots| roots.worktrees.contains(worktree))
        };
        self.0.retain(|worktree, verdict| {
            Arc::ptr_eq(&verdict.changes, &inputs.changes) && watched(worktree)
        });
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
        let watched = self.watcher_revision().is_some();
        if watched && self.roots.as_ref() == Some(&roots) {
            return self.watcher_revision();
        }
        if !(watched && self.follow(&roots)) {
            self.clear();
            self.revision.fetch_add(1, Ordering::SeqCst);
            // A late callback from the previous subscription must not poison
            // the replacement watch's health.
            self.healthy = Arc::new(AtomicBool::new(true));
            self.changes = Arc::default();
            self.watched = Arc::new(RwLock::new(Some(Arc::new(roots.clone()))));
            let paths = roots.stamps.iter().map(|stamp| stamp.path.as_path());
            let Some(watcher) = self.watch(&outermost(paths)) else {
                self.clear();
                return None;
            };
            self.roots = Some(roots);
            self.watchers = vec![watcher];
        }
        self.watcher_revision()
    }

    /// Take over `roots` without giving up the watches on what stays. `false`
    /// when something that stays was replaced, so that all has to start again.
    fn follow(&mut self, roots: &WatchRoots) -> bool {
        let Some(known) = &self.roots else {
            return false;
        };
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
        // Everything in the common Git directory is watched from the start.
        let added = roots
            .stamps
            .iter()
            .map(|stamp| stamp.path.as_path())
            .filter(|path| !before.contains_key(*path) && !path.starts_with(&roots.common));
        let added = outermost(added);
        if !added.is_empty() && self.watchers.len() > MAX_ADDED_WATCHES {
            return false;
        }
        let new_worktrees = roots
            .worktrees
            .iter()
            .filter(|worktree| !known.worktrees.contains(worktree))
            .map(|worktree| StatusScope::Worktree(worktree.clone()))
            .collect();
        // First the roots, so that no notice of the new watch is misread.
        *self.watched.write().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::new(roots.clone()));
        if !added.is_empty() {
            let Some(watcher) = self.watch(&added) else {
                return false;
            };
            self.watchers.push(watcher);
        }
        // It may have been scanned before, with nobody looking since.
        self.status_changes().note(new_worktrees);
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.roots = Some(roots.clone());
        true
    }

    fn watch(&self, paths: &[&Path]) -> Option<notify::RecommendedWatcher> {
        let changes = Arc::clone(&self.changes);
        let revision = Arc::clone(&self.revision);
        let healthy = Arc::clone(&self.healthy);
        let watched = Arc::clone(&self.watched);
        let mut watcher = notify::recommended_watcher(move |event| {
            let roots = watched
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let Some(roots) = roots else {
                return;
            };
            if let Some(scopes) = record_change(event, &roots, &revision, &healthy) {
                changes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .note(scopes);
            }
        })
        .ok()?;
        for path in paths {
            watcher.watch(path, notify::RecursiveMode::Recursive).ok()?;
        }
        Some(watcher)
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
        self.roots = None;
        self.external = None;
    }
}

/// The paths that no other one contains: a recursive watch covers the rest.
fn outermost<'a>(paths: impl Iterator<Item = &'a Path>) -> Vec<&'a Path> {
    let paths: Vec<_> = paths.collect();
    let covered = |path: &Path| {
        let mut others = paths.iter().filter(|other| **other != path);
        others.any(|other| path.starts_with(other))
    };
    paths
        .iter()
        .copied()
        .filter(|path| !covered(path))
        .collect()
}

/// Git discovers its own includes and path interpolation once. Subsequent
/// observations read those small files, including paths that do not yet exist.
struct ExternalGitInputs {
    contexts: Vec<PathBuf>,
    environment: Vec<(OsString, OsString)>,
    files: Vec<FileFingerprint>,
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
        paths.extend(roots.git_input_files());
        let files = discover_files(&contexts, paths)?;
        let inputs = Self {
            contexts,
            environment,
            files,
        };
        inputs.is_current().then_some(inputs)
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
                .all(|(path, previous)| file_fingerprint(path).as_ref() == Some(previous))
    }
}

type FileFingerprint = (PathBuf, Option<[u8; 32]>);

/// `paths` and every file the configuration of `contexts` names, as they are.
fn discover_files(
    contexts: &[PathBuf],
    mut paths: BTreeSet<PathBuf>,
) -> Option<Vec<FileFingerprint>> {
    let mut confirmed_paths = paths.clone();
    discover_all_config_inputs(contexts, &mut paths)?;
    let files = paths
        .iter()
        .map(|path| file_fingerprint(path).map(|fingerprint| (path.clone(), fingerprint)))
        .collect::<Option<_>>()?;
    // A config may introduce a new include between the first query and
    // the byte capture. Confirm the dependency graph before trusting it.
    discover_all_config_inputs(contexts, &mut confirmed_paths)?;
    (paths == confirmed_paths).then_some(files)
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
    let name = path.file_name().and_then(|name| name.to_str());
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        // No packed branch is no packed branch, with the file or without it.
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && name == Some("packed-refs") =>
        {
            Vec::new()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    let read = match name {
        Some("config") => without_branch_sections(&bytes),
        Some("packed-refs") => local_packed_branches(&bytes),
        _ => bytes,
    };
    Some(Some(Sha256::digest(read).into()))
}

/// A Git configuration without `[branch "…"]`: which branch follows which is no
/// input of `git status --porcelain=v1`, and every new branch adds a section.
/// What is not certain to be such a section is kept.
fn without_branch_sections(config: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(config.len());
    let (mut in_branch, mut continued) = (false, false);
    for line in config.split_inclusive(|byte| *byte == b'\n') {
        let text = line.trim_ascii();
        if !continued && text.starts_with(b"[") {
            in_branch = text.starts_with(b"[branch \"")
                && text.ends_with(b"\"]")
                && text.iter().filter(|byte| **byte == b'[').count() == 1;
        }
        continued = text.ends_with(b"\\");
        if !in_branch {
            kept.extend_from_slice(line);
        }
    }
    kept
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

    /// Files of the Git directories that `git status` reads and whose content
    /// every scan compares, whatever the watch says.
    fn git_input_files(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let of_each = self
            .git
            .iter()
            .flat_map(|root| ["HEAD", "config", "config.worktree"].map(|name| root.join(name)));
        of_each.chain(["packed-refs", "info/exclude"].map(|name| self.common.join(name)))
    }

    /// The `git status` answers that a change at `path`, which is `relevant`,
    /// can alter. Whatever is not known to be local counts for all of them.
    fn status_scopes(&self, path: &Path) -> Vec<StatusScope> {
        if path == self.common
            || self
                .git
                .iter()
                .chain(&self.worktrees)
                .any(|root| root != path && root.starts_with(path))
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
                // Compared by what they say; see `git_input_files`.
                || matches!(
                    relative.as_str(),
                    "config" | "packed-refs" | "packed-refs.new" | "info/exclude"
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
            return !path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.ends_with(".lock") || name.ends_with(".lock.holder.json")
            });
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
            cache.retain_watched(&inputs);
            let mut measured = Vec::new();
            for worktree in worktrees {
                let answer = cache.dirty(&inputs, worktree, || {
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
        assert_eq!(scan(&[&one, &two]), ["one", "two"]);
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
                .map(|path| (path.clone(), file_fingerprint(&path).unwrap()))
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
    fn a_verdict_is_measured_again_once_it_is_due() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let mut inputs = WorkScanInputs::default();
        inputs.observe_roots(&repo, std::slice::from_ref(&repo));
        inputs.external = Some(ExternalGitInputs {
            contexts: Vec::new(),
            environment: Vec::new(),
            files: Vec::new(),
        });
        let mut cache = WorktreeStatusCache::default();
        assert!(!cache.dirty(&inputs, &repo, || Ok(false)).unwrap());
        assert!(!cache.dirty(&inputs, &repo, || Ok(true)).unwrap());
        for verdict in cache.0.values_mut() {
            verdict.due = Some(Instant::now());
        }
        assert!(cache.dirty(&inputs, &repo, || Ok(true)).unwrap());
        assert_ne!(
            verdict_lifetime(Path::new("one")),
            verdict_lifetime(Path::new("two"))
        );
    }

    #[test]
    fn a_new_branch_or_a_pruned_remote_is_no_input_of_a_status() {
        let config = b"[core]\n\tbare = false\n[branch \"work/one\"]\n\tremote = origin\n\tmerge = refs/heads/work/one\n[submodule \"x\"]\n\tignore = all\n";
        let without = b"[core]\n\tbare = false\n[submodule \"x\"]\n\tignore = all\n";
        assert_eq!(without_branch_sections(config), without);
        // Whatever may be something else stays.
        for unclear in [
            &b"[branch \"a\"] [core]\n\tbare = true\n"[..],
            b"[branch]\n\tautoSetupMerge = true\n",
            b"[core]\n\tpager = a \\\n[branch \"a\"]\n\tx = y\n",
            b"[branch \"a\"] remote = origin\n",
        ] {
            assert_eq!(without_branch_sections(unclear), unclear);
        }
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
        notice(repo.join(".git/info/attributes"));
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
            // A worktree that goes is nothing to the others.
            (git.join("worktrees/one"), worktree(&one)),
            (one.clone(), worktree(&one)),
            (git.join("worktrees"), vec![StatusScope::Everywhere]),
            // Every scan compares these by what they say.
            (git.join("config"), Vec::new()),
            (git.join("info/exclude"), Vec::new()),
            (git.join("packed-refs"), Vec::new()),
            (git.join("gwt-pm-session.json"), Vec::new()),
            (git.join("info/attributes"), vec![StatusScope::Everywhere]),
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
