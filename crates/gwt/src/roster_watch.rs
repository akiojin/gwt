//! One look-out for the records that every project's roster is made from: the
//! Session files and the agent registry.
//!
//! Every open project used to watch both shared folders by itself. A seat at
//! work writes locks, deliveries and runtime states below the Session folder
//! all the time, so each such write woke one watcher and one debouncer per
//! open project. This one tells the few names that matter apart before
//! anything else happens, and speaks once for all projects.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use notify::Watcher;

/// Changes that follow each other this closely are told once.
const SETTLE: Duration = Duration::from_millis(250);

/// The folders whose files make up the rosters, as written and as resolved: a
/// notification may name either.
struct RosterFolders {
    sessions: [PathBuf; 2],
    registry: [PathBuf; 2],
}

impl RosterFolders {
    fn resolve(sessions: &Path, registry: &Path) -> Self {
        let both = |path: PathBuf| [dunce::canonicalize(&path).unwrap_or(path.clone()), path];
        Self {
            sessions: both(sessions.to_path_buf()),
            registry: both(registry.parent().unwrap_or(registry).to_path_buf())
                .map(|folder| folder.join(registry.file_name().unwrap_or_default())),
        }
    }

    fn holds(&self, path: &Path) -> bool {
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            return path
                .parent()
                .is_some_and(|parent| self.sessions.iter().any(|folder| folder == parent));
        }
        self.registry.iter().any(|registry| registry == path)
    }
}

pub struct RosterWatch {
    // Dropping the watcher closes the channel, which ends the thread.
    watcher: Option<notify::RecommendedWatcher>,
    thread: Option<thread::JoinHandle<()>>,
}

impl RosterWatch {
    /// Call `changed` on a thread of its own after any change.
    pub fn start(
        sessions: &Path,
        registry: &Path,
        changed: impl Fn() + Send + 'static,
    ) -> notify::Result<Self> {
        let registry_folder = registry.parent().unwrap_or(registry);
        for folder in [sessions, registry_folder] {
            std::fs::create_dir_all(folder)?;
        }
        let folders = RosterFolders::resolve(sessions, registry);
        let (told, news) = mpsc::channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                // An error or a rescan means that changes may have been missed.
                let matters = event.map_or(true, |event| {
                    event.need_rescan()
                        || (!event.kind.is_access()
                            && event.paths.iter().any(|path| folders.holds(path)))
                });
                if matters {
                    let _ = told.send(());
                }
            })?;
        // One folder that cannot be watched does not silence the other.
        let [first, second] = [sessions, registry_folder]
            .map(|folder| watcher.watch(folder, notify::RecursiveMode::NonRecursive));
        if let (Err(error), Ok(())) | (Ok(()), Err(error)) = (&first, &second) {
            tracing::warn!(%error, "one of the two roster folders is not watched");
        }
        first.or(second)?;
        let thread = thread::Builder::new()
            .name("gwt-roster-watch".into())
            .spawn(move || tell_settled(&news, changed))?;
        Ok(Self {
            watcher: Some(watcher),
            thread: Some(thread),
        })
    }
}

fn tell_settled(news: &mpsc::Receiver<()>, changed: impl Fn()) {
    while news.recv().is_ok() {
        let settled = Instant::now() + SETTLE;
        loop {
            match news.recv_timeout(settled.saturating_duration_since(Instant::now())) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        changed();
    }
}

impl Drop for RosterWatch {
    fn drop(&mut self) {
        drop(self.watcher.take());
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                tracing::warn!("the roster watch ended with a panic");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_session_files_and_the_registry_matter() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let sessions = temp.path().join("sessions");
        let registry = temp.path().join("machine-state/roster.json");
        std::fs::create_dir_all(&sessions).unwrap();
        let folders = RosterFolders::resolve(&sessions, &registry);
        assert!(folders.holds(&sessions.join("one.toml")));
        assert!(folders.holds(&dunce::canonicalize(&sessions).unwrap().join("one.toml")));
        assert!(folders.holds(&registry));
        for other in [
            sessions.join("runtime/one.toml"),
            sessions.join(".one.lock"),
            sessions.join("one.toml.tmp"),
            sessions.join("roster.json"),
            registry.with_file_name("agent-settings.json"),
            temp.path().join("elsewhere/one.toml"),
        ] {
            assert!(!folders.holds(&other), "{}", other.display());
        }
    }

    #[test]
    fn a_change_of_either_record_is_told_until_the_watch_ends() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let sessions = temp.path().join("sessions");
        let registry = temp.path().join("machine-state/roster.json");
        let (tell, told) = mpsc::channel();
        let watch = RosterWatch::start(&sessions, &registry, move || {
            let _ = tell.send(());
        })
        .unwrap();
        for _ in 0..3 {
            std::fs::write(sessions.join("one.toml"), "x").unwrap();
            gwt_core::test_support::recv_event(&told, "a Session file changed");
            std::fs::write(registry.with_extension("tmp"), "{}").unwrap();
            std::fs::rename(registry.with_extension("tmp"), &registry).unwrap();
            gwt_core::test_support::recv_event(&told, "the registry changed");
        }
        drop(watch);
        // The thread is gone, and with it the sender: this ends.
        while told.recv().is_ok() {}
    }
}
