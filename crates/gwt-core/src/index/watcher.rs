//! Per-Worktree filesystem watcher with debounce and batching.
//!
//! Wraps `notify-debouncer-mini` to:
//! - Honor `.gitignore` rules via the `ignore` crate
//! - Debounce bursts of events for `WatcherConfig::debounce` (default 2 s)
//! - Split batches at `WatcherConfig::batch_limit` paths (default 100)
//!
//! The watcher does NOT trigger ChromaDB writes itself; consumers
//! drain `WatcherHandle::recv_batch()` and dispatch the appropriate
//! index job per batch. The consumer selects incremental reuse only when the
//! current store and manifest support it; otherwise the runner rebuilds in full.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use notify::RecursiveMode;
use notify_debouncer_mini::{
    new_debouncer_opt, Config as DebouncerConfig, DebounceEventResult, DebouncedEventBatch,
    Debouncer,
};
use tokio::sync::mpsc;

#[cfg(target_os = "macos")]
#[path = "watcher_macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
type NativeWatcher = macos::WorktreeWatcher;
#[cfg(not(target_os = "macos"))]
type NativeWatcher = notify::RecommendedWatcher;

#[cfg(feature = "test-support")]
#[path = "watcher_fixture.rs"]
pub mod fixture;

use crate::{
    error::{GwtError, Result},
    index::path_policy::{
        build_project_ignore_matcher, default_index_path_policy, IndexPathPolicy,
        ProjectIgnoreMatcher,
    },
};

/// Tunable parameters for `start_watcher`.
#[derive(Debug, Clone)]
pub struct WatcherConfig {
    pub debounce: Duration,
    pub batch_limit: usize,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_secs(2),
            batch_limit: 100,
        }
    }
}

/// One debounced batch of changed paths.
#[derive(Debug, Clone)]
pub struct WatcherBatch {
    pub changed_paths: Vec<PathBuf>,
    /// The OS dropped events, so any path under the root may have changed.
    /// The consumer must rescan the whole worktree; `changed_paths` is empty.
    pub rescan: bool,
}

/// Handle returned from `start_watcher`. Drop or call `shutdown()` to stop.
pub struct WatcherHandle {
    rx: mpsc::Receiver<WatcherBatch>,
    _debouncer: WatcherGuard,
    _shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    forwarder: Option<tokio::task::JoinHandle<()>>,
}

// Keep the backend's concrete type private and retain its Drop lifetime.
enum WatcherGuard {
    Native {
        _debouncer: Debouncer<NativeWatcher>,
    },
    #[cfg(feature = "test-support")]
    Fixture { _debouncer: Box<dyn Send + Sync> },
}

impl WatcherHandle {
    /// Receive the next batch. Returns `None` if the watcher has been shut
    /// down or the inner channel has closed.
    pub async fn recv_batch(&mut self) -> Option<WatcherBatch> {
        self.rx.recv().await
    }

    /// Stop the watcher and release resources.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self._shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.forwarder.take() {
            let _ = handle.await;
        }
        // Debouncer Drop releases notify resources.
    }
}

/// Start a per-Worktree watcher rooted at `worktree_path`. Returns a handle
/// the caller can poll for batches.
pub fn start_watcher(worktree_path: &Path, cfg: WatcherConfig) -> Result<WatcherHandle> {
    start_watcher_with::<NativeWatcher>(worktree_path, cfg, |debouncer| WatcherGuard::Native {
        _debouncer: debouncer,
    })
}

fn start_watcher_with<W: notify::Watcher>(
    worktree_path: &Path,
    cfg: WatcherConfig,
    guard: impl FnOnce(Debouncer<W>) -> WatcherGuard,
) -> Result<WatcherHandle> {
    if !worktree_path.is_dir() {
        return Err(GwtError::Other(format!(
            "worktree path is not a directory: {}",
            worktree_path.display()
        )));
    }

    // Canonicalize the worktree path so that filesystem events (which `notify`
    // delivers using the canonical form on macOS — `/var` → `/private/var`)
    // share the same prefix when we run gitignore filtering.
    let worktree_path_owned =
        dunce::canonicalize(worktree_path).unwrap_or_else(|_| worktree_path.to_path_buf());
    let worktree_path = worktree_path_owned.as_path();

    let policy = default_index_path_policy();
    let ignore_matcher = build_gitignore(worktree_path);

    // Bridge sync notify callback → tokio mpsc. `None` asks for a full rescan.
    let (raw_tx, raw_rx) = std::sync::mpsc::channel::<Option<Vec<PathBuf>>>();
    let mut debouncer: Debouncer<W> = new_debouncer_opt(
        DebouncerConfig::default().with_timeout(cfg.debounce),
        move |res: DebounceEventResult| {
            let change = match res {
                Ok(DebouncedEventBatch::Events(events)) => {
                    Some(events.into_iter().map(|e| e.path).collect())
                }
                // An unknown future batch kind gets the safe answer too.
                Ok(_) => None,
                Err(_) => return,
            };
            let _ = raw_tx.send(change);
        },
    )
    .map_err(|e| GwtError::Other(format!("debouncer init: {e}")))?;

    debouncer
        .watcher()
        .watch(worktree_path, RecursiveMode::Recursive)
        .map_err(|e| GwtError::Other(format!("watch path: {e}")))?;

    let (tx, rx) = mpsc::channel::<WatcherBatch>(64);
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let worktree_owned = worktree_path.to_path_buf();
    let batch_limit = cfg.batch_limit;

    let forwarder = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }

            let mut accumulated: Vec<PathBuf> = Vec::new();
            let mut rescan = false;
            // Drain everything currently in the sync channel non-blockingly.
            while let Ok(change) = raw_rx.try_recv() {
                match change {
                    Some(paths) => accumulated.extend(paths),
                    None => rescan = true,
                }
            }
            if rescan {
                // The rescan covers every path drained with it.
                let batch = WatcherBatch {
                    changed_paths: Vec::new(),
                    rescan: true,
                };
                if tx.send(batch).await.is_err() {
                    return;
                }
                continue;
            }
            if accumulated.is_empty() {
                continue;
            }

            // Filter through the shared project index path policy.
            let filtered: Vec<PathBuf> = accumulated
                .into_iter()
                .filter(|p| !is_ignored(&policy, &ignore_matcher, &worktree_owned, p))
                .collect();
            if filtered.is_empty() {
                continue;
            }

            // Split into ≤batch_limit chunks and emit each as its own batch.
            for batch in split_batches(&filtered, batch_limit) {
                if tx.send(batch).await.is_err() {
                    return;
                }
            }
        }
    });

    Ok(WatcherHandle {
        rx,
        _debouncer: guard(debouncer),
        _shutdown_tx: Some(shutdown_tx),
        forwarder: Some(forwarder),
    })
}

fn split_batches(paths: &[PathBuf], batch_limit: usize) -> impl Iterator<Item = WatcherBatch> + '_ {
    paths.chunks(batch_limit).map(|chunk| WatcherBatch {
        changed_paths: chunk.to_vec(),
        rescan: false,
    })
}

fn build_gitignore(worktree: &Path) -> ProjectIgnoreMatcher {
    build_project_ignore_matcher(worktree)
}

#[cfg(test)]
fn is_builtin_skip(worktree: &Path, path: &Path) -> bool {
    default_index_path_policy().is_builtin_denied_path(worktree, path)
}

fn is_ignored(
    policy: &IndexPathPolicy,
    matcher: &ProjectIgnoreMatcher,
    worktree: &Path,
    path: &Path,
) -> bool {
    !policy.is_indexable_path(matcher, worktree, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn target_descendants_are_excluded_before_path_filtering() {
        use notify::Watcher;

        for target_exists in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let root = dunce::canonicalize(temp.path()).unwrap();
            let target = root.join("target");
            if target_exists {
                std::fs::create_dir(&target).unwrap();
            }
            let mut watcher = NativeWatcher::new(|_| {}, notify::Config::default()).unwrap();
            watcher.watch(&root, RecursiveMode::Recursive).unwrap();
            // Observe the actual native subscription, not a fake that implements
            // exclusion itself. Successful registration before Start excludes
            // descendants before any debounce callback or path-policy filter.
            assert_eq!(
                watcher.startup_trace(),
                vec![
                    macos::StartupStep::Excluded(vec![target]),
                    macos::StartupStep::Started
                ],
                "native exclusion must precede delivery (pre-existing={target_exists})"
            );
        }
    }

    #[test]
    fn batch_size_limit_splits_burst() {
        let paths: Vec<_> = (0..200)
            .map(|n| PathBuf::from(format!("f{n}.rs")))
            .collect();
        let batches: Vec<_> = split_batches(&paths, 100).collect();
        assert_eq!(batches.len(), 2);
        assert!(batches.iter().all(|batch| batch.changed_paths.len() <= 100));
        assert_eq!(
            batches
                .into_iter()
                .flat_map(|batch| batch.changed_paths)
                .collect::<Vec<_>>(),
            paths,
            "batch splitting must retain every path in order"
        );
    }

    #[test]
    fn config_defaults() {
        let cfg = WatcherConfig::default();
        assert_eq!(cfg.debounce, Duration::from_secs(2));
        assert_eq!(cfg.batch_limit, 100);
    }

    #[test]
    fn rejects_non_directory() {
        let result = start_watcher(Path::new("/nonexistent/path/xyz"), WatcherConfig::default());
        assert!(result.is_err());
    }

    #[test]
    fn removed_specs_archive_prefix_is_not_builtin_skip() {
        let root = Path::new("/repo");
        let path = root.join("specs-archive/SPEC-10/spec.md");

        assert!(!is_builtin_skip(root, &path));
    }

    #[test]
    fn gwt_work_memory_md_is_watched_despite_gwt_skip() {
        let root = Path::new("/repo");
        let path = root.join(".gwt/work/memory.md");

        let policy = default_index_path_policy();
        let gi = build_gitignore(root);
        assert!(!is_ignored(&policy, &gi, root, &path));
    }

    #[test]
    fn gwt_work_discussions_md_is_watched_despite_gwt_skip() {
        let root = Path::new("/repo");
        let path = root.join(".gwt/work/discussions.md");

        let policy = default_index_path_policy();
        let gi = build_gitignore(root);
        assert!(!is_ignored(&policy, &gi, root, &path));
    }

    #[test]
    fn gwt_work_events_jsonl_remains_skipped() {
        let root = Path::new("/repo");
        let path = root.join(".gwt/work/events.jsonl");

        let policy = default_index_path_policy();
        let gi = build_gitignore(root);
        assert!(is_ignored(&policy, &gi, root, &path));
    }

    #[test]
    fn canonical_work_event_shards_and_writer_temp_residue_remain_skipped() {
        let root = Path::new("/repo");
        let policy = default_index_path_policy();
        let gi = build_gitignore(root);

        for relative in [
            format!(".gwt/work/events/{}.jsonl", "a".repeat(64)),
            format!(".gwt/work/events/aa/{}.jsonl", "a".repeat(64)),
            format!(".gwt/work/events/.{}.jsonl.create-123-test", "b".repeat(64)),
            format!(
                ".gwt/work/events/bb/.{}.jsonl.create-123-test",
                "b".repeat(64)
            ),
        ] {
            let path = root.join(relative);
            assert!(is_ignored(&policy, &gi, root, &path), "{}", path.display());
        }
    }

    #[test]
    fn tasks_todo_md_remains_skipped() {
        let root = Path::new("/repo");
        let path = root.join("tasks/todo.md");

        let policy = default_index_path_policy();
        let gi = build_gitignore(root);
        assert!(is_ignored(&policy, &gi, root, &path));
    }

    #[test]
    fn tasks_spec_archive_dir_remains_skipped() {
        let root = Path::new("/repo");
        let path = root.join("tasks/spec-1939/notes.md");

        let policy = default_index_path_policy();
        let gi = build_gitignore(root);
        assert!(is_ignored(&policy, &gi, root, &path));
    }
}
