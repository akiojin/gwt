//! Tokio job spawning and lifecycle reconciliation for the index runner.
//!
//! This module owns the Rust side of:
//! - Reconciling `~/.gwt/index/<repo-hash>/worktrees/` against `git worktree list`
//!   and removing orphans + legacy `$WORKTREE/.gwt/index/` directories
//! - Cleaning up legacy worktree-scoped SPEC index artifacts after SPEC index
//!   moved to the repo root
//! - Refreshing the Issue index according to a TTL window
//! - Spawning the Python runner as background tokio tasks
//!
//! The actual ChromaDB writes happen inside the Python runner. This module
//! never touches sqlite directly.

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use crate::process_console::RunningCommand;
use crate::timestamp::UtcTimestamp;
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::{
    error::{GwtError, Result},
    index::view::{FileIndexGcPinDescriptor, WorktreeViewDescriptor, WorktreeViewHead},
    repo_hash::RepoHash,
    worktree_hash::compute_worktree_hash,
};

pub use crate::index::view::FileIndexGcPinKind;

// =====================================================================
// reconcile_repo
// =====================================================================

/// Inputs needed to reconcile the index storage layout for a single repo.
#[derive(Debug, Clone)]
pub struct ReconcileOptions {
    /// Override of `~/.gwt/index/`. Tests inject a tempdir here.
    pub index_root: PathBuf,
    pub repo_hash: RepoHash,
    /// Absolute paths of every worktree currently registered with git for
    /// this repository.
    pub active_worktree_paths: Vec<PathBuf>,
    /// Absolute paths of every worktree where a legacy `$WORKTREE/.gwt/index/`
    /// directory should be removed.
    pub legacy_worktree_dirs: Vec<PathBuf>,
}

/// Reconcile orphan worktree-hash directories under
/// `<index_root>/<repo>/worktrees/` and delete legacy `$WORKTREE/.gwt/index/`.
pub fn reconcile_repo(opts: &ReconcileOptions) -> Result<()> {
    // 1. Compute the set of valid wt-hashes from the active worktree paths.
    let mut valid_hashes = std::collections::HashSet::new();
    for path in &opts.active_worktree_paths {
        if let Ok(h) = compute_worktree_hash(path) {
            let hash = h.as_str().to_string();
            remove_legacy_worktree_specs_artifacts(&opts.index_root, &opts.repo_hash, &hash)?;
            valid_hashes.insert(hash);
        }
    }

    // 2. Walk <index_root>/<repo>/worktrees/ and remove orphans.
    let worktrees_dir = opts
        .index_root
        .join(opts.repo_hash.as_str())
        .join("worktrees");
    if worktrees_dir.is_dir() {
        for entry in std::fs::read_dir(&worktrees_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let hash = name.to_string_lossy().to_string();
            if !valid_hashes.contains(&hash) {
                let path = entry.path();
                if path.is_dir() {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
        }
    }

    // 3. Remove legacy $WORKTREE/.gwt/index/ directories.
    for wt in &opts.legacy_worktree_dirs {
        let legacy = wt.join(".gwt").join("index");
        if legacy.exists() && !legacy_index_is_tracked(wt) {
            let _ = std::fs::remove_dir_all(&legacy);
        }
    }

    // Reconcile on the existing refresh/startup path, before a new writer pins
    // its artifacts. The sweep was previously only called by tests.
    let now = time::OffsetDateTime::now_utc();
    let sweep = sweep_file_index_v2(&FileIndexGcOptions {
        index_root: opts.index_root.clone(),
        repo_hash: opts.repo_hash.clone(),
        active_worktree_hashes: valid_hashes.into_iter().collect(),
        now_unix_nanos: i64::try_from(now.unix_timestamp_nanos())
            .unwrap_or(i64::MAX)
            .max(0) as u64,
        artifact_ttl: Duration::from_secs(24 * 60 * 60),
        worktree_grace: Duration::from_secs(24 * 60 * 60),
    });
    match sweep {
        Ok(report) if !report.deleted.is_empty() || !report.retry_pending.is_empty() => {
            tracing::info!(
                deleted = report.deleted.len(),
                retry_pending = report.retry_pending.len(),
                "file-index artifact reconciliation"
            );
        }
        Err(error) => {
            // Reachability validation fails closed for GC, but housekeeping
            // must not prevent the refresh path from repairing a corrupt head.
            tracing::warn!(%error, "file-index artifact reconciliation skipped");
        }
        Ok(_) => {}
    }

    Ok(())
}

/// Whether the worktree's repository tracks anything under `.gwt/index/`.
///
/// Deleting tracked files would dirty the target repository (Issue #2790), so
/// removing them is left to an explicit migration by its owner. The probe
/// observes the ambient operation deadline; one that cannot start or finish
/// counts as tracked. A directory outside any repository has nothing tracked.
fn legacy_index_is_tracked(worktree: &Path) -> bool {
    use crate::process_console::{
        spawn_logged_blocking, ProcessConsoleHub, ProcessKind, SpawnOptions,
    };

    let args = ["ls-files", "--", ".gwt/index"];
    match spawn_logged_blocking(
        &ProcessConsoleHub::new(),
        ProcessKind::Git,
        "git",
        &args,
        SpawnOptions::new("git ls-files -- .gwt/index")
            .current_dir(worktree)
            .forward_output(false),
    ) {
        Ok(output) => match output.exit_code {
            Some(0) => !output.stdout.is_empty(),
            Some(_) => false,
            None => true,
        },
        Err(_) => true,
    }
}

fn remove_legacy_worktree_specs_artifacts(
    index_root: &Path,
    repo: &RepoHash,
    worktree_hash: &str,
) -> Result<()> {
    let worktree_dir = index_root
        .join(repo.as_str())
        .join("worktrees")
        .join(worktree_hash);
    let legacy_specs = worktree_dir.join("specs");
    if legacy_specs.exists() {
        std::fs::remove_dir_all(&legacy_specs)?;
    }
    let legacy_manifest = worktree_dir.join("manifest-specs.json");
    if legacy_manifest.exists() {
        std::fs::remove_file(&legacy_manifest)?;
    }
    Ok(())
}

/// Synchronously remove the index directory for a single worktree.
///
/// Called by non-interactive worktree lifecycle handlers when a worktree is
/// removed and its per-worktree file indexes should be deleted eagerly.
pub fn remove_worktree_index(
    index_root: &Path,
    repo: &RepoHash,
    worktree_hash: &str,
) -> Result<()> {
    let _ = repo;
    let target = index_root
        .join(repo.as_str())
        .join("worktrees")
        .join(worktree_hash);
    if target.exists() {
        std::fs::remove_dir_all(&target)?;
    }
    Ok(())
}

// =====================================================================
// Phase 71 reachability GC
// =====================================================================

const FILE_INDEX_V2_DIR: &str = "file-index-v2";
const GC_LEASES_DIR: &str = "leases";
const GC_LOCK_FILE: &str = ".lock";
const GC_PIN_FILE: &str = "pin.json";
const GC_ORPHAN_MARKER: &str = ".gc-orphaned.json";
const GC_RETIRED_DIR: &str = ".gc-retired";

/// Deterministic inputs for one repository-scoped file-index v2 sweep.
#[derive(Debug, Clone)]
pub struct FileIndexGcOptions {
    pub index_root: PathBuf,
    pub repo_hash: RepoHash,
    pub active_worktree_hashes: Vec<String>,
    pub now_unix_nanos: u64,
    pub artifact_ttl: Duration,
    pub worktree_grace: Duration,
}

/// Observable outcome of a best-effort sweep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileIndexGcReport {
    pub deleted: Vec<PathBuf>,
    pub retry_pending: Vec<PathBuf>,
}

/// A cross-process liveness pin held while a reader, migration, or
/// continuation needs immutable v2 artifacts.
///
/// `pin.json` is diagnostic/mark metadata. The sibling kernel-locked `.lock`
/// file is the liveness source of truth, so process exit releases the pin even
/// when its directory remains behind.
pub struct FileIndexGcPin {
    lock_file: Option<File>,
    pin_dir: PathBuf,
    setup_lock_path: PathBuf,
}

impl FileIndexGcPin {
    pub fn acquire(
        v2_root: &Path,
        kind: FileIndexGcPinKind,
        repo_hash: &str,
        worktree_hash: Option<&str>,
        protected_paths: Vec<PathBuf>,
    ) -> Result<Self> {
        let leases_root = v2_root.join(GC_LEASES_DIR);
        fs::create_dir_all(&leases_root)?;
        let setup_lock_path = leases_root.join(GC_LOCK_FILE);
        let setup_lock = open_gc_lock(&setup_lock_path)?;
        FileExt::lock_exclusive(&setup_lock).map_err(|error| {
            GwtError::Other(format!(
                "lock file-index GC lease registry {}: {error}",
                setup_lock_path.display()
            ))
        })?;

        let mut created_pin_dir = None;
        let result = (|| {
            let pin_id = uuid::Uuid::new_v4().to_string();
            let pin_dir = leases_root.join(&pin_id);
            fs::create_dir(&pin_dir)?;
            created_pin_dir = Some(pin_dir.clone());
            let lock_path = pin_dir.join(GC_LOCK_FILE);
            let lock_file = open_gc_lock(&lock_path)?;
            FileExt::lock_shared(&lock_file).map_err(|error| {
                GwtError::Other(format!(
                    "lock file-index GC pin {}: {error}",
                    lock_path.display()
                ))
            })?;

            let protected_paths = protected_paths
                .iter()
                .map(|path| relative_gc_path_to_wire(path))
                .collect::<Result<Vec<_>>>()?;
            let marker = FileIndexGcPinDescriptor::new(
                pin_id,
                kind,
                repo_hash.to_string(),
                worktree_hash.map(str::to_string),
                protected_paths,
                std::process::id(),
                UtcTimestamp::now().to_rfc3339(),
            )
            .map_err(|error| GwtError::Other(format!("create file-index GC pin: {error}")))?;
            write_json_atomic(&pin_dir.join(GC_PIN_FILE), &marker)?;
            Ok(Self {
                lock_file: Some(lock_file),
                pin_dir,
                setup_lock_path: setup_lock_path.clone(),
            })
        })();

        if result.is_err() {
            if let Some(pin_dir) = created_pin_dir {
                let _ = fs::remove_dir_all(pin_dir);
            }
        }
        let _ = FileExt::unlock(&setup_lock);
        result
    }
}

impl Drop for FileIndexGcPin {
    fn drop(&mut self) {
        let setup_lock = open_gc_lock(&self.setup_lock_path).ok();
        let setup_locked = setup_lock
            .as_ref()
            .is_some_and(|file| FileExt::lock_exclusive(file).is_ok());
        if let Some(lock_file) = self.lock_file.take() {
            let _ = FileExt::unlock(&lock_file);
            drop(lock_file);
        }
        if setup_locked {
            let _ = fs::remove_dir_all(&self.pin_dir);
        }
        if let Some(setup_lock) = setup_lock {
            let _ = FileExt::unlock(&setup_lock);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorktreeGcGraceMarker {
    schema_version: u32,
    first_absent_unix_nanos: u64,
}

pub fn sweep_file_index_v2(options: &FileIndexGcOptions) -> Result<FileIndexGcReport> {
    sweep_file_index_v2_with_remover(options, fs::remove_dir_all)
}

pub fn sweep_file_index_v2_with_remover<F>(
    options: &FileIndexGcOptions,
    remover: F,
) -> Result<FileIndexGcReport>
where
    F: FnMut(PathBuf) -> io::Result<()>,
{
    sweep_file_index_v2_inner(options, remover)
}

fn sweep_file_index_v2_inner<F>(
    options: &FileIndexGcOptions,
    mut remover: F,
) -> Result<FileIndexGcReport>
where
    F: FnMut(PathBuf) -> io::Result<()>,
{
    let v2_root = options
        .index_root
        .join(options.repo_hash.as_str())
        .join(FILE_INDEX_V2_DIR);
    if !v2_root.is_dir() {
        return Ok(FileIndexGcReport::default());
    }

    let leases_root = v2_root.join(GC_LEASES_DIR);
    fs::create_dir_all(&leases_root)?;
    let setup_lock_path = leases_root.join(GC_LOCK_FILE);
    let setup_lock = open_gc_lock(&setup_lock_path)?;
    crate::operation_deadline::lock_exclusive(&setup_lock).map_err(|error| {
        GwtError::Other(format!(
            "lock file-index GC lease registry {}: {error}",
            setup_lock_path.display()
        ))
    })?;

    let sweep_result = (|| {
        let mut protected = HashSet::new();
        let mut candidates = Vec::new();
        collect_gc_pin_roots(
            &v2_root,
            options.repo_hash.as_str(),
            &mut protected,
            &mut candidates,
        )?;
        collect_worktree_roots(options, &v2_root, &mut protected, &mut candidates)?;
        collect_expired_gc_artifacts(
            &v2_root,
            options.now_unix_nanos,
            options.artifact_ttl,
            &mut candidates,
        )?;

        crate::operation_deadline::ensure_remaining("file-index GC candidate sort")?;
        candidates.sort_by(|left, right| {
            left.components()
                .count()
                .cmp(&right.components().count())
                .then_with(|| left.cmp(right))
        });
        candidates.dedup();

        let mut report = FileIndexGcReport::default();
        let retirement_root = v2_root.join(GC_RETIRED_DIR);
        let mut retired = Vec::new();
        for candidate in candidates {
            if crate::operation_deadline::ensure_remaining("file-index GC retirement").is_err() {
                report.retry_pending.push(candidate);
                break;
            }
            if !candidate.exists() || gc_paths_intersect(&candidate, &protected) {
                continue;
            }
            if candidate.starts_with(&retirement_root) {
                retired.push((candidate.clone(), candidate));
                continue;
            }
            fs::create_dir_all(&retirement_root)?;
            let destination = retirement_root.join(uuid::Uuid::new_v4().to_string());
            // Atomically retire while new pins are excluded. Once the registry
            // is released, a new writer can rebuild but cannot reuse this path.
            match fs::rename(&candidate, &destination) {
                Ok(()) => retired.push((candidate, destination)),
                Err(_) => report.retry_pending.push(candidate),
            }
        }
        Ok::<_, GwtError>((report, retired))
    })();

    let _ = FileExt::unlock(&setup_lock);
    let (mut report, retired) = sweep_result?;
    for (original, path) in retired {
        // Recursive disk I/O must not hold up new readers, nor drain an entire
        // backlog after the refresh operation's existing deadline has expired.
        if crate::operation_deadline::ensure_remaining("file-index GC deletion").is_err() {
            report.retry_pending.push(path);
            continue;
        }
        match remover(path.clone()) {
            Ok(()) => report.deleted.push(original),
            Err(_) => report.retry_pending.push(path),
        }
    }
    Ok(report)
}

fn open_gc_lock(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

fn relative_gc_path_to_wire(path: &Path) -> Result<String> {
    if path.is_absolute() {
        return Err(GwtError::Other(format!(
            "file-index GC pin path must be relative: {}",
            path.display()
        )));
    }
    let components = path
        .components()
        .map(|component| match component {
            std::path::Component::Normal(value) => value
                .to_str()
                .map(str::to_string)
                .ok_or_else(|| GwtError::Other("file-index GC pin path must be UTF-8".to_string())),
            _ => Err(GwtError::Other(format!(
                "file-index GC pin path is unsafe: {}",
                path.display()
            ))),
        })
        .collect::<Result<Vec<_>>>()?;
    if components.is_empty() {
        return Err(GwtError::Other(
            "file-index GC pin path must not be empty".to_string(),
        ));
    }
    Ok(components.join("/"))
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        GwtError::Other(format!(
            "file-index GC path has no parent: {}",
            path.display()
        ))
    })?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("gc-json"),
        uuid::Uuid::new_v4()
    ));
    let result = (|| {
        let bytes = serde_json::to_vec(value)
            .map_err(|error| GwtError::Other(format!("serialize file-index GC JSON: {error}")))?;
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        sync_gc_directory(parent)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(unix)]
fn sync_gc_directory(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_gc_directory(_path: &Path) -> Result<()> {
    Ok(())
}

fn is_gc_lock_contended(error: &io::Error) -> bool {
    crate::operation_deadline::is_lock_contended(error)
}

fn collect_gc_pin_roots(
    v2_root: &Path,
    expected_repo_hash: &str,
    protected: &mut HashSet<PathBuf>,
    candidates: &mut Vec<PathBuf>,
) -> Result<()> {
    let leases_root = v2_root.join(GC_LEASES_DIR);
    for entry in fs::read_dir(&leases_root)? {
        crate::operation_deadline::ensure_remaining("file-index GC pin scan")?;
        let entry = entry?;
        if entry.file_name() == GC_LOCK_FILE || !entry.file_type()?.is_dir() {
            continue;
        }
        let pin_dir = entry.path();
        let lock_path = pin_dir.join(GC_LOCK_FILE);
        let lock_file = open_gc_lock(&lock_path)?;
        match FileExt::try_lock_exclusive(&lock_file) {
            Ok(()) => {
                let _ = FileExt::unlock(&lock_file);
                drop(lock_file);
                candidates.push(pin_dir);
            }
            Err(error) if is_gc_lock_contended(&error) => {
                let marker_path = pin_dir.join(GC_PIN_FILE);
                let marker_bytes = fs::read(&marker_path).map_err(|error| {
                    GwtError::Other(format!(
                        "read live file-index GC pin {}: {error}",
                        marker_path.display()
                    ))
                })?;
                let marker: FileIndexGcPinDescriptor = serde_json::from_slice(&marker_bytes)
                    .map_err(|error| {
                        GwtError::Other(format!(
                            "invalid live file-index GC pin {}: {error}",
                            marker_path.display()
                        ))
                    })?;
                let directory_pin_id = entry.file_name().to_string_lossy().into_owned();
                if marker.pin_id != directory_pin_id || marker.repo_hash != expected_repo_hash {
                    return Err(GwtError::Other(format!(
                        "file-index GC pin authority mismatch at {}",
                        marker_path.display()
                    )));
                }
                for relative in &marker.protected_paths {
                    protected.insert(v2_root.join(relative));
                }
            }
            Err(error) => {
                return Err(GwtError::Other(format!(
                    "probe file-index GC pin {}: {error}",
                    lock_path.display()
                )));
            }
        }
    }
    Ok(())
}

fn collect_worktree_roots(
    options: &FileIndexGcOptions,
    v2_root: &Path,
    protected: &mut HashSet<PathBuf>,
    candidates: &mut Vec<PathBuf>,
) -> Result<()> {
    let worktrees_root = v2_root.join("worktrees");
    if !worktrees_root.is_dir() {
        return Ok(());
    }
    let active = options
        .active_worktree_hashes
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    for entry in fs::read_dir(&worktrees_root)? {
        crate::operation_deadline::ensure_remaining("file-index GC worktree scan")?;
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let worktree_root = entry.path();
        let worktree_hash = entry.file_name().to_string_lossy().to_string();
        let grace_marker_path = worktree_root.join(GC_ORPHAN_MARKER);
        let retain_head_closure = if active.contains(worktree_hash.as_str()) {
            if grace_marker_path.exists() {
                fs::remove_file(&grace_marker_path)?;
            }
            true
        } else {
            let recorded = match fs::read(&grace_marker_path) {
                Ok(bytes) => serde_json::from_slice::<WorktreeGcGraceMarker>(&bytes)
                    .ok()
                    .filter(|marker| marker.schema_version == 1),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            let marker = match recorded {
                Some(marker) => marker,
                // An unreadable marker proves no absence, so the grace restarts.
                None => {
                    let marker = WorktreeGcGraceMarker {
                        schema_version: 1,
                        first_absent_unix_nanos: options.now_unix_nanos,
                    };
                    write_json_atomic(&grace_marker_path, &marker)?;
                    marker
                }
            };
            let elapsed = options
                .now_unix_nanos
                .saturating_sub(marker.first_absent_unix_nanos) as u128;
            if elapsed > options.worktree_grace.as_nanos() {
                candidates.push(worktree_root.clone());
                false
            } else {
                true
            }
        };

        if retain_head_closure {
            for head in ["head.json", "head.previous.json"] {
                let Err(error) = collect_head_file_closure(
                    v2_root,
                    options.repo_hash.as_str(),
                    &worktree_hash,
                    &worktree_root.join(head),
                    protected,
                ) else {
                    continue;
                };
                crate::operation_deadline::ensure_remaining("file-index GC head scan")?;
                // What a damaged closure reaches is unknown: its own worktree
                // and any shared base. Everything else is still decidable.
                tracing::warn!(%error, "file-index GC keeps a damaged worktree and every base");
                protected.insert(worktree_root.clone());
                protected.insert(v2_root.join("bases"));
            }
        }
    }
    Ok(())
}

fn collect_head_file_closure(
    v2_root: &Path,
    expected_repo_hash: &str,
    expected_worktree_hash: &str,
    head_path: &Path,
    protected: &mut HashSet<PathBuf>,
) -> Result<()> {
    crate::operation_deadline::ensure_remaining("file-index GC head scan")?;
    if !head_path.is_file() {
        return Ok(());
    }
    let head_bytes = fs::read(head_path)?;
    let head: WorktreeViewHead = serde_json::from_slice(&head_bytes).map_err(|error| {
        GwtError::Other(format!(
            "invalid file-index WorktreeView head {}: {error}",
            head_path.display()
        ))
    })?;
    let mut view_ids = vec![head.active_view_id];
    if let Some(previous) = head.previous_view_id {
        view_ids.push(previous);
    }
    for view_id in view_ids {
        crate::operation_deadline::ensure_remaining("file-index GC view scan")?;
        let view_dir = v2_root
            .join("worktrees")
            .join(expected_worktree_hash)
            .join("views")
            .join(&view_id);
        let descriptor_path = view_dir.join("descriptor.json");
        let descriptor_bytes = fs::read(&descriptor_path).map_err(|error| {
            GwtError::Other(format!(
                "read file-index WorktreeView descriptor {}: {error}",
                descriptor_path.display()
            ))
        })?;
        let descriptor: WorktreeViewDescriptor = serde_json::from_slice(&descriptor_bytes)
            .map_err(|error| {
                GwtError::Other(format!(
                    "invalid file-index WorktreeView descriptor {}: {error}",
                    descriptor_path.display()
                ))
            })?;
        if descriptor.view_id != view_id
            || descriptor.repo_hash != expected_repo_hash
            || descriptor.worktree_hash != expected_worktree_hash
        {
            return Err(GwtError::Other(format!(
                "file-index WorktreeView authority mismatch at {}",
                descriptor_path.display()
            )));
        }
        protected.insert(view_dir);
        protected.insert(v2_root.join("bases").join(descriptor.base_generation_id));
        protected.insert(
            v2_root
                .join("worktrees")
                .join(expected_worktree_hash)
                .join("overlays")
                .join(descriptor.overlay_generation_id),
        );
    }
    Ok(())
}

fn collect_expired_gc_artifacts(
    root: &Path,
    now_unix_nanos: u64,
    ttl: Duration,
    candidates: &mut Vec<PathBuf>,
) -> Result<()> {
    // Only inspect layout containers, never recurse into immutable Chroma
    // stores or the embedding CAS. Cache size must not make every refresh a
    // full recursive filesystem walk.
    collect_gc_artifact_container(&root.join("bases"), now_unix_nanos, ttl, true, candidates)?;
    collect_gc_artifact_container(&root.join("cas"), now_unix_nanos, ttl, false, candidates)?;
    let retired = root.join(GC_RETIRED_DIR);
    if retired.is_dir() {
        for entry in fs::read_dir(retired)? {
            crate::operation_deadline::ensure_remaining("file-index GC retired scan")?;
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                candidates.push(entry.path());
            }
        }
    }
    let worktrees = root.join("worktrees");
    if worktrees.is_dir() {
        for entry in fs::read_dir(worktrees)? {
            crate::operation_deadline::ensure_remaining("file-index GC container scan")?;
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                for container in ["overlays", "views"] {
                    collect_gc_artifact_container(
                        &entry.path().join(container),
                        now_unix_nanos,
                        ttl,
                        true,
                        candidates,
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn collect_gc_artifact_container(
    root: &Path,
    now_unix_nanos: u64,
    ttl: Duration,
    completed_artifacts: bool,
    candidates: &mut Vec<PathBuf>,
) -> Result<()> {
    crate::operation_deadline::ensure_remaining("file-index GC artifact scan")?;
    if !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        crate::operation_deadline::ensure_remaining("file-index GC artifact scan")?;
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(created_at) = gc_artifact_created_at(&name) {
            let elapsed = now_unix_nanos.saturating_sub(created_at) as u128;
            // The mark set already protects all live writers/continuations.
            // A dead writer's staging has nothing to resume; don't retain it
            // for another day after each interrupted background build.
            if name.contains(".staging-") || elapsed > ttl.as_nanos() {
                candidates.push(path);
            }
        } else if completed_artifacts
            && !name.starts_with('.')
            && path.join("descriptor.json").is_file()
        {
            // Completed artifacts have a zero unreferenced-cache budget.
            // Active/previous closures and live pins are filtered at deletion.
            candidates.push(path);
        }
    }
    Ok(())
}

fn gc_artifact_created_at(name: &str) -> Option<u64> {
    if !name.starts_with('.') {
        return None;
    }
    let (prefix_and_time, pid) = name.rsplit_once('-')?;
    pid.parse::<u32>().ok()?;
    let (prefix, created_at) = prefix_and_time.rsplit_once('-')?;
    if !prefix.ends_with(".staging") && !prefix.ends_with(".quarantine") {
        return None;
    }
    created_at.parse().ok()
}

fn gc_paths_intersect(candidate: &Path, protected: &HashSet<PathBuf>) -> bool {
    protected
        .iter()
        .any(|root| candidate.starts_with(root) || root.starts_with(candidate))
}

// =====================================================================
// refresh_issues_if_stale
// =====================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IssueMetadata {
    schema_version: u32,
    last_full_refresh: String,
    ttl_minutes: u64,
    #[serde(default)]
    document_count: u64,
    /// Every cached Issue is closed, so the index holds none (FR-435).
    #[serde(default)]
    source_all_closed: bool,
}

impl IssueMetadata {
    /// False when the index is empty although nothing explains it.
    fn holds_its_source(&self) -> bool {
        self.document_count > 0 || self.source_all_closed
    }
}

/// Issues runners must terminate before their heavy lease expires.
pub const ISSUE_INDEX_BUILD_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Check the supported published Issue storage contract without opening Chroma.
/// The Python reader additionally verifies that every member exists in the pool.
pub fn issue_store_exists(repo_dir: &Path) -> bool {
    use serde_json::Value;

    let generations = repo_dir.join("issues.gen");
    let pointer = generations.join("active.json");
    let store = (|| -> Option<PathBuf> {
        if !pointer.exists() {
            return Some(repo_dir.join("issues"));
        }
        let pointer: Value = serde_json::from_slice(&fs::read(pointer).ok()?).ok()?;
        let generation = pointer.get("generation")?.as_str()?;
        if !generation.starts_with("gen-")
            || generation.len() <= 4
            || !generation
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return None;
        }
        let generation = generations.join(generation);
        let schema_version = pointer.get("schema_version")?.as_u64()?;
        if schema_version == 1 {
            return pointer
                .get("writer_protocol")
                .is_none()
                .then_some(generation);
        }
        if schema_version != 2
            || pointer.get("writer_protocol")?.as_str() != Some("issues-records-v1")
            || pointer.get("scope")?.as_str() != Some("issues")
            || pointer.get("delta").is_some()
        {
            return None;
        }
        let membership: Value =
            serde_json::from_slice(&fs::read(generation.join("membership.json")).ok()?).ok()?;
        let members = membership.get("members")?.as_object()?;
        let mut storage_ids = HashSet::new();
        if membership.as_object()?.len() != 5
            || membership.get("schema_version")?.as_u64() != Some(1)
            || membership.get("writer_protocol")?.as_str() != Some("issues-records-v1")
            || membership.get("record_layout")?.as_str() != Some("issue-spec-chunks-v1")
            || pointer.get("document_count")?.as_u64() != Some(members.len() as u64)
            || !members.iter().all(|(logical_id, storage_id)| {
                !logical_id.is_empty()
                    && logical_id.is_ascii()
                    && storage_id.as_str().is_some_and(|storage_id| {
                        storage_id.len() == 64
                            && storage_id
                                .bytes()
                                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
                            && storage_ids.insert(storage_id)
                    })
            })
        {
            return None;
        }
        let digest = crate::index::view::canonical_json_sha256(&membership["members"]);
        if membership.get("members_digest")?.as_str() != Some(digest.as_str())
            || pointer.get("membership_digest")?.as_str() != Some(digest.as_str())
        {
            return None;
        }
        Some(generations.join("record-stores/issues-records-v1/store"))
    })();
    store.is_some_and(|store| store.join("chroma.sqlite3").is_file())
}

/// Source drift can reuse vectors, but a missing/inconsistent manifest cannot.
pub fn issue_rebuild_mode(index_root: &Path, repo_hash: &str) -> &'static str {
    let repo_dir = index_root.join(repo_hash);
    let read = |path: &Path| -> Option<serde_json::Value> {
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    };
    let valid = (|| {
        let count = read(&repo_dir.join("issues/meta.json"))?
            .get("document_count")?
            .as_u64()?;
        let manifest = read(&repo_dir.join("manifest-issues.json"))?;
        let entries = manifest
            .as_array()
            .or_else(|| manifest.get("entries")?.as_array())?;
        Some(
            count > 0
                && count == entries.len() as u64
                && issue_store_exists(&repo_dir)
                && entries.iter().all(|entry| {
                    ["path", "content_hash"].iter().all(|key| {
                        entry
                            .get(key)
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|value| !value.is_empty())
                    })
                }),
        )
    })()
    .unwrap_or(false);
    if valid {
        "incremental"
    } else {
        "full"
    }
}

/// Run the issues child with the shared process-tree deadline enforcement.
pub fn run_issue_index_command(
    command: &std::process::Command,
) -> io::Result<std::process::Output> {
    use crate::process_console::{ProcessConsoleHub, ProcessKind, SpawnOptions};
    let deadline = std::time::Instant::now() + ISSUE_INDEX_BUILD_TIMEOUT;
    let deadline =
        crate::operation_deadline::current().map_or(deadline, |outer| outer.min(deadline));
    let mut options = SpawnOptions::new("project index rebuild issues").forward_output(false);
    options.current_dir = command.get_current_dir().map(Path::to_path_buf);
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => options.envs.push((key.to_owned(), value.to_owned())),
            None => options.remove_env.push(key.to_owned()),
        }
    }
    let args: Vec<_> = command.get_args().collect();
    let output = crate::process_console::spawn_logged_blocking_with_deadline(
        &ProcessConsoleHub::new(),
        ProcessKind::IndexRunner,
        command.get_program(),
        &args,
        options,
        deadline,
    )?;
    #[cfg(unix)]
    let status = {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(output.exit_code.unwrap_or(1) << 8)
    };
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(output.exit_code.unwrap_or(1) as u32)
    };
    Ok(std::process::Output {
        status,
        stdout: output.stdout.into_bytes(),
        stderr: output.stderr.into_bytes(),
    })
}

/// Trait abstraction over the Python runner spawn so tests can substitute a
/// recording double.
pub trait RunnerSpawner: Send + Sync {
    fn spawn_index_issues(
        &self,
        repo_hash: &str,
        project_root: &Path,
        respect_ttl: bool,
    ) -> std::io::Result<()>;
}

#[derive(Debug, Clone)]
pub struct RefreshIssuesOptions {
    pub index_root: PathBuf,
    pub repo_hash: RepoHash,
    pub project_root: PathBuf,
    pub ttl: Duration,
}

/// Outcome of a single `refresh_issues_if_stale` invocation. Lets callers
/// distinguish "actually spawned a runner" from "TTL still valid, skipped".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshDecision {
    /// Index was missing or stale; the spawner was invoked.
    Spawned,
    /// TTL has not expired yet. `remaining_seconds` is how long until the
    /// next refresh becomes due.
    SkippedWithinTtl { remaining_seconds: u64 },
}

/// Refresh the Issue index if (a) no metadata exists, or (b) the recorded
/// `last_full_refresh` is older than `ttl`. Returns immediately after
/// dispatching to the spawner — the spawner is responsible for any
/// background work.
pub async fn refresh_issues_if_stale<S: RunnerSpawner + ?Sized>(
    opts: &RefreshIssuesOptions,
    spawner: &S,
) -> Result<RefreshDecision> {
    let issues_dir = gwt_index_repo_dir_under(&opts.index_root, &opts.repo_hash).join("issues");
    let meta_path = issues_dir.join("meta.json");
    let mut remaining_seconds: u64 = 0;
    let stale = if meta_path.is_file() {
        match read_issue_meta(&meta_path) {
            Some(meta)
                if meta.holds_its_source()
                    && issues_dir.parent().is_some_and(issue_store_exists) =>
            {
                match UtcTimestamp::parse_rfc3339(&meta.last_full_refresh) {
                    Some(dt) => {
                        let age = UtcTimestamp::now().signed_duration_since(dt);
                        let age_std = Duration::try_from(age).unwrap_or(Duration::MAX);
                        if age_std >= opts.ttl {
                            true
                        } else {
                            remaining_seconds = (opts.ttl - age_std).as_secs();
                            false
                        }
                    }
                    None => true,
                }
            }
            _ => true,
        }
    } else {
        true
    };

    if stale {
        spawner
            .spawn_index_issues(opts.repo_hash.as_str(), &opts.project_root, false)
            .map_err(|e| GwtError::Other(format!("spawn issue index: {e}")))?;
        Ok(RefreshDecision::Spawned)
    } else {
        Ok(RefreshDecision::SkippedWithinTtl { remaining_seconds })
    }
}

fn gwt_index_repo_dir_under(index_root: &Path, repo: &RepoHash) -> PathBuf {
    index_root.join(repo.as_str())
}

fn read_issue_meta(path: &Path) -> Option<IssueMetadata> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// FR-394 post-lock revalidation: true when the issue index meta records a
/// full refresh at or after `since`, meaning an equivalent refresh finished
/// while this caller waited for the coordinator lock and the duplicate can
/// be skipped.
pub fn issue_index_refreshed_since(
    index_root: &Path,
    repo_hash: &str,
    since: UtcTimestamp,
) -> bool {
    let meta_path = index_root.join(repo_hash).join("issues").join("meta.json");
    let Some(meta) = read_issue_meta(&meta_path) else {
        return false;
    };
    if !meta.holds_its_source() || !issue_store_exists(&index_root.join(repo_hash)) {
        return false;
    }
    let Some(last) = UtcTimestamp::parse_rfc3339(&meta.last_full_refresh) else {
        return false;
    };
    last >= since
}

// =====================================================================
// Default RunnerSpawner: spawns the actual Python runner via tokio
// =====================================================================

/// Default `RunnerSpawner` that fires the real Python runner in a detached
/// tokio task. Used by the desktop app in production; tests prefer a recording
/// double.
#[derive(Debug, Clone)]
pub struct PythonRunnerSpawner {
    pub python_executable: PathBuf,
    pub runner_script: PathBuf,
}

impl PythonRunnerSpawner {
    /// Spawn the detached issue index runner with an explicit coordinator
    /// root. Tests use this seam to avoid sharing host-wide coordinator state.
    pub fn spawn_index_issues_with_coordinator_root(
        &self,
        repo_hash: &str,
        project_root: &Path,
        respect_ttl: bool,
        coordinator_root: &Path,
    ) -> std::io::Result<()> {
        self.spawn_index_issues_with_coordinator(
            repo_hash,
            project_root,
            respect_ttl,
            Some(coordinator_root.to_path_buf()),
        )
    }

    fn spawn_index_issues_with_coordinator(
        &self,
        repo_hash: &str,
        project_root: &Path,
        respect_ttl: bool,
        coordinator_root: Option<PathBuf>,
    ) -> std::io::Result<()> {
        // A missing venv python must surface synchronously to the caller;
        // once the job is detached behind the coordinator only logs would
        // see it.
        if !self.python_executable.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "index runner python not found: {}",
                    self.python_executable.display()
                ),
            ));
        }
        // SPEC-1924 FR-039 / SPEC-2809 Phase D-runner — emit a
        // `gwt.process.summary` start event so the Console window's
        // runner tab and the Logs Process facet observe the Python
        // chroma index runner spawn.
        let label = format!(
            "{} {} --action index-issues",
            self.python_executable.display(),
            self.runner_script.display(),
        );
        let running = RunningCommand::start(
            &crate::process_console::global(),
            crate::process_console::ProcessKind::IndexRunner,
            label,
            None,
        );
        tracing::info!(
            target: "gwt.process.summary",
            kind = "runner",
            spawn_id = running.spawn_id(),
            label = %running.label(),
            phase = "start",
            respect_ttl = respect_ttl,
            "process start",
        );

        let mut cmd = crate::process::hidden_command(&self.python_executable);
        cmd.arg(&self.runner_script)
            .arg("--action")
            .arg("index-issues")
            .arg("--repo-hash")
            .arg(repo_hash)
            .arg("--project-root")
            .arg(project_root)
            .arg("--qos")
            .arg("background");
        if respect_ttl {
            cmd.arg("--respect-ttl");
        }
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // Fire-and-forget for the caller, but the detached thread routes the
        // heavy index build through the host-wide coordinator (SPEC #1939
        // Phase 70 FR-379/FR-382) and drains the child while it runs.
        let repo_hash = repo_hash.to_string();
        let project_root = project_root.to_path_buf();
        std::thread::Builder::new()
            .name("gwt-index-issues".to_string())
            .spawn(move || {
                run_coordinated_issue_index(
                    &repo_hash,
                    &project_root,
                    cmd,
                    running,
                    coordinator_root.as_deref(),
                );
            })
            .map(|_| ())
    }
}

impl RunnerSpawner for PythonRunnerSpawner {
    fn spawn_index_issues(
        &self,
        repo_hash: &str,
        project_root: &Path,
        respect_ttl: bool,
    ) -> std::io::Result<()> {
        self.spawn_index_issues_with_coordinator(repo_hash, project_root, respect_ttl, None)
    }
}

/// Timeouts for the coordinated background issue index build.
const ISSUE_INDEX_ADMISSION_TIMEOUT: Duration = Duration::from_secs(30);
const ISSUE_INDEX_HEAVY_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const ISSUE_INDEX_SHARED_WAIT_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Issue #4140: the longest this job may keep the host-wide heavy lease.
///
/// The runner used to hold it for its entire run — 30 minutes and more when a
/// corrupt index forced a full rebuild — and every agent's `verify.run` was
/// refused with `host busy` for that whole time. The cap is the backstop for
/// claimants that never register (a raw `cargo test`); a claimant that does
/// register is served within one [`ISSUE_INDEX_HEAVY_YIELD_POLL`] instead.
const ISSUE_INDEX_HEAVY_MAX_HOLD: Duration = ISSUE_INDEX_BUILD_TIMEOUT;
/// How fast the job notices a higher-priority model-lane claimant (a query
/// encode or manual rebuild) queueing behind it.
const ISSUE_INDEX_HEAVY_YIELD_POLL: Duration = Duration::from_millis(200);

fn run_coordinated_issue_index(
    repo_hash: &str,
    project_root: &Path,
    cmd: std::process::Command,
    running: RunningCommand,
    coordinator_root: Option<&Path>,
) {
    let (spawn_id, label) = (running.spawn_id(), running.label().to_string());
    let end = issue_index_run(repo_hash, project_root, cmd, spawn_id, coordinator_root);
    for line in end.said.lines().filter(|line| !line.is_empty()) {
        running.say(line);
    }
    running.end(end.exit_code);
    tracing::info!(
        target: "gwt.process.summary",
        kind = "runner",
        spawn_id = spawn_id,
        label = %label,
        phase = "end",
        success = end.success,
        "process end",
    );
}

/// How the index run ended, for whoever watches its command.
struct IssueRunEnd {
    success: bool,
    /// None when the runner did not run.
    exit_code: Option<i32>,
    said: String,
}

impl IssueRunEnd {
    /// The runner writes its progress to stderr and then its answer, with the
    /// reason of a failure, to stdout.
    fn ran(output: &std::process::Output) -> Self {
        let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
        Self {
            success: output.status.success(),
            exit_code: output.status.code(),
            said: text(&output.stderr) + "\n" + &text(&output.stdout),
        }
    }

    fn done(said: impl Into<String>) -> Self {
        Self {
            success: true,
            exit_code: None,
            said: said.into(),
        }
    }

    fn failed(said: impl Into<String>) -> Self {
        Self {
            success: false,
            ..Self::done(said)
        }
    }
}

fn issue_index_run(
    repo_hash: &str,
    project_root: &Path,
    mut cmd: std::process::Command,
    spawn_id: u64,
    coordinator_root: Option<&Path>,
) -> IssueRunEnd {
    use crate::index_coordinator::{
        IndexCoordinator, JobAdmission, JobOutcome, JobPriority, TargetKey,
    };

    let coordinator = match coordinator_root
        .map(IndexCoordinator::open)
        .unwrap_or_else(IndexCoordinator::open_default)
    {
        Ok(coordinator) => coordinator,
        Err(err) => {
            tracing::warn!(
                target: "gwt::index",
                spawn_id = spawn_id,
                error = %err,
                "issue index skipped: coordinator unavailable"
            );
            return IssueRunEnd::failed(format!("skipped: coordinator unavailable: {err}"));
        }
    };
    let key = TargetKey::repo_shared(repo_hash, "issues");
    let requested_at = UtcTimestamp::now();
    match coordinator.request_job(&key, JobPriority::Background, ISSUE_INDEX_ADMISSION_TIMEOUT) {
        Ok(JobAdmission::Owner(guard)) => {
            cmd.arg("--mode").arg(issue_rebuild_mode(
                &crate::index::paths::gwt_index_root(),
                repo_hash,
            ));
            // FR-394 post-lock revalidation: skip the duplicate when an
            // equivalent refresh completed while we queued for the target.
            if issue_index_refreshed_since(
                &crate::index::paths::gwt_index_root(),
                repo_hash,
                requested_at,
            ) {
                let _ = guard.complete(crate::index_coordinator::JobOutcome::Completed);
                tracing::info!(
                    target: "gwt::index",
                    spawn_id = spawn_id,
                    "issue index skipped: refreshed while waiting for the coordinator"
                );
                return IssueRunEnd::done("skipped: refreshed while waiting for the coordinator");
            }
            // The TTL is what makes the hold visible to everyone else: it is
            // published in the heavy ticket, so `verify.lease.status` and the
            // `verify.run` refusal can quote a real deadline instead of the
            // `0s left` an untimed lease used to report (Issue #4140 AC-3).
            // The cap stays the 10-minute one from #4140 rather than the
            // generic `INDEX_HEAVY_LEASE_TTL`: this job is the holder that
            // starved verification, so it gets the tighter bound.
            let mut heavy = match guard
                .acquire_heavy_with_ttl(ISSUE_INDEX_HEAVY_TIMEOUT, ISSUE_INDEX_HEAVY_MAX_HOLD)
            {
                Ok(heavy) => heavy,
                Err(err) => {
                    tracing::warn!(
                        target: "gwt::index",
                        spawn_id = spawn_id,
                        error = %err,
                        "issue index skipped: heavy lease unavailable"
                    );
                    let message = format!("heavy lease unavailable: {err}");
                    let _ = guard.complete(JobOutcome::Failed {
                        message: message.clone(),
                    });
                    return IssueRunEnd::failed(message);
                }
            };
            heavy.record_runner_context(project_root, "index-issues", "background");
            // Drain the runner on a worker thread so this thread can keep
            // watching the lease. `wait_with_output` has to own the child to
            // pump both pipes, so polling it here instead would risk filling
            // a pipe and deadlocking the very job we are timing.
            let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let runner_flag = std::sync::Arc::clone(&running);
            let runner = std::thread::Builder::new()
                .name("gwt-index-issues-runner".to_string())
                .spawn(move || {
                    let result = run_issue_index_command(&cmd);
                    runner_flag.store(false, std::sync::atomic::Ordering::SeqCst);
                    result
                });
            let runner = match runner {
                Ok(runner) => runner,
                Err(err) => {
                    tracing::warn!(
                        target: "gwt::index",
                        spawn_id = spawn_id,
                        error = %err,
                        "issue index runner thread spawn failed"
                    );
                    drop(heavy);
                    let _ = guard.complete(JobOutcome::Failed {
                        message: err.to_string(),
                    });
                    return IssueRunEnd::failed(format!("runner thread spawn failed: {err}"));
                }
            };
            if let Some(reason) = heavy.hold_while(ISSUE_INDEX_HEAVY_YIELD_POLL, || {
                running.load(std::sync::atomic::Ordering::SeqCst)
            }) {
                // The runner keeps going without the lease: a background index
                // rebuild must never be the reason an agent cannot verify.
                tracing::info!(
                    target: "gwt::index",
                    spawn_id = spawn_id,
                    reason = reason.as_str(),
                    "issue index handed the host heavy lease back while still running"
                );
            }
            let (outcome, end) = match runner.join().unwrap_or_else(|_| {
                Err(std::io::Error::other("issue index runner thread panicked"))
            }) {
                Ok(output) if output.status.success() => {
                    tracing::info!(target: "gwt::index", result = %String::from_utf8_lossy(&output.stdout), "issue index runner completed");
                    let end = IssueRunEnd::ran(&output);
                    (JobOutcome::Completed, end)
                }
                Ok(output) => {
                    tracing::warn!(
                        target: "gwt::index",
                        spawn_id = spawn_id,
                        exit_status = %output.status,
                        stderr = %String::from_utf8_lossy(&output.stderr),
                        stdout = %String::from_utf8_lossy(&output.stdout),
                        "issue index runner failed"
                    );
                    let message = format!("issue index runner exited with {}", output.status);
                    let end = IssueRunEnd::ran(&output);
                    (JobOutcome::Failed { message }, end)
                }
                Err(err) => {
                    tracing::warn!(
                        target: "gwt::index",
                        spawn_id = spawn_id,
                        error = %err,
                        "issue index runner spawn failed"
                    );
                    let message = err.to_string();
                    let end = IssueRunEnd::failed(format!("the runner did not finish: {message}"));
                    (JobOutcome::Failed { message }, end)
                }
            };
            let _ = guard.complete(outcome);
            end
        }
        Ok(JobAdmission::Joined(waiter)) => {
            // An equivalent issue index build is already running host-wide;
            // coalesce instead of spawning a duplicate model load (FR-382).
            match waiter.wait(ISSUE_INDEX_SHARED_WAIT_TIMEOUT) {
                Ok(crate::index_coordinator::JobOutcome::Completed) => {
                    tracing::info!(
                        target: "gwt::index",
                        spawn_id = spawn_id,
                        "issue index coalesced into a concurrent equivalent job"
                    );
                    IssueRunEnd::done("joined a build that was already running")
                }
                Ok(outcome) => {
                    tracing::warn!(
                        target: "gwt::index",
                        spawn_id = spawn_id,
                        outcome = ?outcome,
                        "coalesced issue index job did not complete successfully"
                    );
                    IssueRunEnd::failed("the build that was already running did not finish")
                }
                Err(err) => {
                    tracing::warn!(
                        target: "gwt::index",
                        spawn_id = spawn_id,
                        error = %err,
                        "waiting on the shared issue index job failed"
                    );
                    IssueRunEnd::failed(format!("waiting for the running build failed: {err}"))
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                target: "gwt::index",
                spawn_id = spawn_id,
                error = %err,
                "issue index skipped: job admission failed"
            );
            IssueRunEnd::failed(format!("skipped: job admission failed: {err}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::repo_hash::compute_repo_hash;

    #[test]
    fn gc_recognizes_the_platform_lock_contention_error() {
        assert!(is_gc_lock_contended(&fs2::lock_contended_error()));
    }

    #[test]
    fn gc_scan_stops_at_the_operation_deadline_without_selecting_artifacts() {
        let tmp = tempfile::tempdir().unwrap();
        let artifact = tmp.path().join("obsolete");
        fs::create_dir(&artifact).unwrap();
        fs::write(artifact.join("descriptor.json"), "{}").unwrap();
        let _clock =
            crate::operation_deadline::ScopedOperationClock::set(std::time::Instant::now());
        let deadline = crate::operation_deadline::ScopedOperationDeadline::enter(
            crate::operation_deadline::now(),
        );
        let mut candidates = vec![];
        assert!(collect_gc_artifact_container(
            tmp.path(),
            0,
            Duration::from_secs(3600),
            true,
            &mut candidates,
        )
        .is_err());
        assert!(candidates.is_empty());
        assert!(artifact.is_dir());
        drop(deadline);
        collect_gc_artifact_container(
            tmp.path(),
            0,
            Duration::from_secs(3600),
            true,
            &mut candidates,
        )
        .unwrap();
        assert_eq!(candidates, vec![artifact]);
    }

    #[derive(Default, Clone)]
    struct RecordingSpawner {
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl RunnerSpawner for RecordingSpawner {
        fn spawn_index_issues(
            &self,
            repo_hash: &str,
            project_root: &Path,
            respect_ttl: bool,
        ) -> std::io::Result<()> {
            self.calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(format!(
                    "{}|{}|{}",
                    repo_hash,
                    project_root.display(),
                    respect_ttl
                ));
            Ok(())
        }
    }

    #[tokio::test]
    async fn refresh_kicks_when_meta_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = compute_repo_hash("https://github.com/example/repo.git");
        let spawner = RecordingSpawner::default();
        let opts = RefreshIssuesOptions {
            index_root: tmp.path().join("idx"),
            repo_hash: repo,
            project_root: tmp.path().to_path_buf(),
            ttl: Duration::from_secs(15 * 60),
        };
        refresh_issues_if_stale(&opts, &spawner).await.unwrap();
        assert_eq!(
            spawner
                .calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            1
        );
    }

    #[test]
    fn reconcile_removes_orphan_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let idx = tmp.path().join("idx");
        let repo = compute_repo_hash("https://github.com/example/repo.git");
        let orphan = idx
            .join(repo.as_str())
            .join("worktrees")
            .join("deadbeefdeadbeef");
        std::fs::create_dir_all(&orphan).unwrap();

        let opts = ReconcileOptions {
            index_root: idx,
            repo_hash: repo,
            active_worktree_paths: Vec::new(),
            legacy_worktree_dirs: Vec::new(),
        };
        reconcile_repo(&opts).unwrap();
        assert!(!orphan.exists());
    }

    #[tokio::test]
    async fn refresh_does_not_skip_an_empty_issue_index_within_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = compute_repo_hash("https://github.com/example/empty-issues.git");
        let issues = tmp.path().join(repo.as_str()).join("issues");
        std::fs::create_dir_all(&issues).unwrap();
        std::fs::write(
            issues.join("meta.json"),
            serde_json::json!({"schema_version": 2, "ttl_minutes": 15, "last_full_refresh": UtcTimestamp::now().to_rfc3339(), "document_count": 0}).to_string(),
        ).unwrap();
        let spawner = RecordingSpawner::default();
        let result = refresh_issues_if_stale(
            &RefreshIssuesOptions {
                index_root: tmp.path().to_path_buf(),
                repo_hash: repo,
                project_root: tmp.path().to_path_buf(),
                ttl: Duration::from_secs(900),
            },
            &spawner,
        )
        .await
        .unwrap();
        assert_eq!(result, RefreshDecision::Spawned);
        assert_eq!(spawner.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_issue_index_is_complete_without_records_only_when_every_issue_is_closed() {
        let meta = |extra: serde_json::Value| -> IssueMetadata {
            let mut value = serde_json::json!({
                "schema_version": 2, "ttl_minutes": 15,
                "last_full_refresh": "2026-12-25T00:00:00+00:00", "document_count": 0,
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value(value).unwrap()
        };
        assert!(!meta(serde_json::json!({})).holds_its_source());
        assert!(meta(serde_json::json!({"source_all_closed": true})).holds_its_source());
        assert!(meta(serde_json::json!({"document_count": 1})).holds_its_source());
    }
}
