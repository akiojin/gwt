//! Demand-driven background history for the daemon. No ledger or Issue cache
//! reads take place while the publication lock is held.
use super::HistoryBatch;
use notify::{RecursiveMode, Watcher};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};
use tokio::sync::Notify;

#[derive(Default)]
struct State {
    requested: BTreeSet<u64>,
    revision: u64,
    published: Option<HistoryBatch>,
    changed: BTreeSet<u64>,
    reset: bool,
}

#[derive(Default)]
pub(crate) struct Reader {
    state: Mutex<State>,
    wake: Notify,
}

type Readers = BTreeMap<PathBuf, Weak<Reader>>;
fn readers() -> &'static Mutex<Readers> {
    static READERS: OnceLock<Mutex<Readers>> = OnceLock::new();
    READERS.get_or_init(Default::default)
}

pub(super) fn lookup(root: &Path) -> Option<Arc<Reader>> {
    readers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(root)?
        .upgrade()
}

impl Reader {
    pub(crate) fn install(root: &Path) -> Arc<Self> {
        let reader = Arc::new(Self::default());
        let mut map = readers().lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| v.strong_count() > 0);
        map.insert(root.into(), Arc::downgrade(&reader));
        reader
    }

    pub(super) fn request(&self, needed: &[u64]) -> (HistoryBatch, Option<u64>) {
        let pending = || HistoryBatch {
            pending: needed.iter().copied().collect(),
            ..Default::default()
        };
        let Ok(mut state) = self.state.try_lock() else {
            self.wake.notify_one();
            return (pending(), None);
        };
        let requested = needed.iter().copied().collect::<BTreeSet<_>>();
        if requested != state.requested {
            state.requested = requested;
            state.revision += 1;
            state.published = None;
            self.wake.notify_one();
        }
        match &state.published {
            Some(batch) => {
                let mut current = batch.clone();
                current.pending.retain(|n| needed.contains(n));
                (current, Some(state.revision))
            }
            None => (pending(), None),
        }
    }

    pub(super) fn idle(&self) {
        if let Ok(mut state) = self.state.try_lock() {
            if !state.requested.is_empty() {
                state.requested.clear();
                state.published = None;
                state.revision += 1;
            }
        }
    }

    pub(super) fn current(&self, revision: u64) -> bool {
        self.state
            .try_lock()
            .is_ok_and(|state| state.revision == revision && state.published.is_some())
    }

    pub(super) fn invalidate(&self, issue: Option<u64>, reset: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = issue {
            state.changed.insert(n);
        }
        state.reset |= reset;
        state.revision += 1;
        state.published = None;
        if !state.requested.is_empty() {
            self.wake.notify_one();
        }
    }

    fn watch(
        self: &Arc<Self>,
        sessions: &Path,
        cache: &Path,
    ) -> notify::Result<notify::RecommendedWatcher> {
        let weak = Arc::downgrade(self);
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Some(reader) = weak.upgrade() else { return };
                let Ok(event) = event else {
                    reader.invalidate(None, true);
                    return;
                };
                if event.need_rescan() {
                    reader.invalidate(None, true);
                    return;
                }
                if matches!(event.kind, notify::EventKind::Access(_)) {
                    return;
                }
                for path in event.paths {
                    if path.extension().is_some_and(|ext| ext == "toml") {
                        reader.invalidate(None, false);
                    } else if matches!(
                        path.file_name().and_then(|s| s.to_str()),
                        Some("meta.json" | "body.md")
                    ) {
                        let number = path
                            .parent()
                            .and_then(Path::file_name)
                            .and_then(|s| s.to_str())
                            .and_then(|s| s.parse().ok());
                        reader.invalidate(number, number.is_none());
                    } else if let Some(n) = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.parse().ok())
                    {
                        reader.invalidate(Some(n), false);
                    } else if path.ends_with("working-set.json") {
                        reader.invalidate(None, false);
                    }
                }
            })?;
        watcher.watch(sessions, RecursiveMode::NonRecursive)?;
        watcher.watch(cache, RecursiveMode::Recursive)?;
        Ok(watcher)
    }

    pub(crate) async fn run(self: Arc<Self>, root: PathBuf, scan: Arc<Notify>) {
        let mut index = Index::default();
        loop {
            self.wake.notified().await;
            let reader = self.clone();
            let project = root.clone();
            let Ok((next, result)) = tokio::task::spawn_blocking(move || {
                let result = index.refresh(&reader, &project);
                (index, result)
            })
            .await
            else {
                break;
            };
            index = next;
            match result {
                Ok((changed, retry)) => {
                    if changed {
                        scan.notify_one();
                    }
                    if !retry {
                        continue;
                    }
                }
                Err(error) => tracing::warn!(%error,"Agent history unavailable"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            self.wake.notify_one();
        }
    }
}

#[derive(Default)]
pub(super) struct Index {
    watcher: Option<notify::RecommendedWatcher>,
    owners: BTreeMap<u64, Option<u64>>,
}

impl Index {
    pub(super) fn refresh(
        &mut self,
        reader: &Arc<Reader>,
        root: &Path,
    ) -> io::Result<(bool, bool)> {
        let started = std::time::Instant::now();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let cache = crate::issue_cache::issue_cache_root_for_repo_path(root)
            .ok_or_else(|| io::Error::other("No repository cache"))?;
        if self.watcher.is_none() {
            std::fs::create_dir_all(&cache)?;
            std::fs::create_dir_all(&sessions)?;
            self.watcher = Some(reader.watch(&sessions, &cache).map_err(io::Error::other)?);
        }
        let (revision, requested) = {
            let mut state = reader.state.lock().unwrap_or_else(|e| e.into_inner());
            if std::mem::take(&mut state.reset) {
                self.owners.clear();
            }
            for issue in std::mem::take(&mut state.changed) {
                self.owners.remove(&issue);
            }
            (state.revision, state.requested.clone())
        };
        if requested.is_empty() {
            return Ok((false, false));
        }
        let mut batch = HistoryBatch::default();
        let working = crate::issue_monitor_worker::github_remote_owner_and_repo(root)
            .ok()
            .and_then(|(owner, repo)| {
                crate::issue_cache::load_monitor_working_set(&cache, &format!("{owner}/{repo}"))
            });
        let cache = gwt_github::Cache::new(cache);
        let mut reads = 0usize;
        let mut owner_for = |issue| -> io::Result<Option<u64>> {
            if let Some(row) = working.as_ref().and_then(|set| set.rows.get(&issue)) {
                return Ok(if gwt_github::body::is_spec_body(&row.body) {
                    Some(issue)
                } else {
                    crate::knowledge_bridge::parent_spec_from_body(&row.body)
                });
            }
            if let Some(owner) = self.owners.get(&issue) {
                return Ok(*owner);
            }
            if reads >= 128 {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "history batch incomplete",
                ));
            }
            reads += 1;
            let summary = cache
                .load_summary(gwt_github::IssueNumber(issue))
                .ok_or_else(|| io::Error::other("unobserved Issue"))?;
            let owner = if gwt_github::body::is_spec_body(&summary.body) {
                Some(issue)
            } else {
                crate::knowledge_bridge::parent_spec_from_body(&summary.body)
            };
            self.owners.insert(issue, owner);
            Ok(owner)
        };
        for number in requested {
            match owner_for(number) {
                Ok(Some(owner)) => {
                    batch.data.0.insert(number, owner);
                }
                Ok(None) => {}
                Err(_) => {
                    batch.pending.insert(number);
                }
            }
        }
        let specs = batch.data.0.values().copied().collect();
        let history =
            crate::agent_names::resolve_spec_history(root, &sessions, &specs, &mut owner_for);
        for (&number, &spec) in &batch.data.0 {
            match history.as_ref().map(|map| map.get(&spec)) {
                Ok(Some(Some(member))) => {
                    batch.data.1.insert(spec, member.clone());
                }
                Ok(None) => {}
                _ => {
                    batch.pending.insert(number);
                }
            }
        }
        let mut state = reader.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.revision != revision {
            return Ok((false, false));
        }
        let retry = !batch.pending.is_empty();
        let changed = state.published.as_ref() != Some(&batch);
        if changed {
            state.revision += 1;
            state.published = Some(batch);
        }
        tracing::debug!(
            reads,
            elapsed_ms = started.elapsed().as_millis(),
            retry,
            "Background agent schedule history"
        );
        Ok((changed, retry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_8651_stale_ledger_or_issue_membership_invalidates_automatic_assignments() {
        let reader = Reader::default();
        assert!(reader.request(&[41, 42]).0.pending.contains(&41));
        for change in [None, Some(41)] {
            let mut state = reader.state.lock().unwrap();
            state.published = Some(HistoryBatch::default());
            drop(state);
            let (_, Some(rev)) = reader.request(&[41, 42]) else {
                panic!("missing history")
            };
            assert!(reader.current(rev));
            reader.invalidate(change, false);
            assert!(!reader.current(rev));
            assert_eq!(reader.request(&[41, 42]).0.pending.len(), 2);
        }
    }
}
