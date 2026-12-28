//! A Quit that no owner could hear (runtime-daemon FR-059).
//!
//! An owner that is still starting serves nobody yet, so a GUI that leaves then
//! cannot tell it. The GUI leaves a note beside the owner's endpoint instead,
//! and goes. The owner looks for it until a GUI has reached it.
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// A daemon that the leaving GUI had just started counts too. An older note
/// was for an earlier daemon.
const JUST_STARTED: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// How long a daemon that is still starting has to end in order.
const ORDERLY_END: gwt_core::deadline_budget::DeadlineBudget =
    gwt_core::deadline_budget::DeadlineBudget::new("QUIT_DURING_START", Duration::from_secs(3));

/// This process served a GUI, which tells it itself when it leaves.
static SERVED: AtomicBool = AtomicBool::new(false);
/// This process runs agents, which a Quit ends in order however long it takes.
static HAS_AGENTS: AtomicBool = AtomicBool::new(false);

pub(crate) fn served() {
    SERVED.store(true, Ordering::SeqCst);
}

pub(crate) fn has_agents() {
    HAS_AGENTS.store(true, Ordering::SeqCst);
}

#[derive(Debug, Clone)]
pub(crate) struct QuitNote {
    path: PathBuf,
}

impl QuitNote {
    pub(crate) fn of(project_key: &str) -> Self {
        Self::in_home(&gwt_core::paths::gwt_home(), project_key)
    }

    pub(crate) fn in_home(gwt_home: &std::path::Path, project_key: &str) -> Self {
        Self {
            path: gwt_home
                .join("projects")
                .join(project_key)
                .join("runtime/daemon/gui-quit"),
        }
    }

    pub(crate) fn leave(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.path, millis(SystemTime::now()).to_string())
    }

    /// A GUI has the project open: what an earlier one left is over.
    pub(crate) fn clear(&self) {
        match std::fs::remove_file(&self.path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(%error, "an earlier Quit note stays");
            }
            _ => {}
        }
    }

    /// The GUI that this process was started for has quit.
    pub(crate) fn is_for_this_process(&self) -> bool {
        self.is_for(process_started())
    }

    fn is_for(&self, started: SystemTime) -> bool {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|left| left.trim().parse::<u128>().ok())
            .is_some_and(|left| left + JUST_STARTED.as_millis() >= millis(started))
    }

    /// End this process soon after its GUI quit, also in the middle of a start
    /// that waits for something. Ending there is no worse than losing power,
    /// which every record here survives, and no agent runs yet.
    pub(crate) fn watch(self, project_key: &str) {
        process_started();
        let project_key = project_key.to_owned();
        let watching = std::thread::Builder::new()
            .name("gwt-quit-note".into())
            .spawn(move || {
                while !SERVED.load(Ordering::SeqCst) {
                    if self.is_for_this_process() {
                        std::thread::sleep(ORDERLY_END.resolve());
                        // A GUI that came meanwhile took the note back, or
                        // uses this process already.
                        if SERVED.load(Ordering::SeqCst) || !self.is_for_this_process() {
                            continue;
                        }
                        if !HAS_AGENTS.load(Ordering::SeqCst) && !agents_wait(&project_key) {
                            tracing::info!(target: "gwt.owner.recovery", project_key,
                                "gwt quit while this daemon was starting; it ends now");
                            std::process::exit(0);
                        }
                        return;
                    }
                    std::thread::sleep(LOOK_EVERY);
                }
            });
        if let Err(error) = watching {
            tracing::warn!(%error, "a Quit during the start is noticed later");
        }
    }
}

/// Agents of an earlier daemon wait for this one to take them over, and then
/// to end them.
pub(crate) fn agents_wait(project_key: &str) -> bool {
    #[cfg(unix)]
    return !crate::seat_host::seats_of_project(project_key).is_empty();
    #[cfg(not(unix))]
    {
        let _ = project_key;
        false
    }
}

fn process_started() -> SystemTime {
    static STARTED: OnceLock<SystemTime> = OnceLock::new();
    *STARTED.get_or_init(SystemTime::now)
}

fn millis(at: SystemTime) -> u128 {
    at.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_for_the_daemons_that_were_starting_when_the_window_quit() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let note = QuitNote::of("0123456789abcdef");
        let now = SystemTime::now();
        assert!(!note.is_for(now), "nobody quit");
        note.leave().unwrap();
        assert!(note.is_for(now - Duration::from_secs(60)));
        assert!(
            note.is_for(now + Duration::from_secs(2)),
            "started just before the Quit"
        );
        assert!(!note.is_for(now + Duration::from_secs(60)), "a later start");
        assert!(
            !QuitNote::of("fedcba9876543210").is_for(now),
            "another project"
        );
        std::fs::write(&note.path, "").unwrap();
        assert!(!note.is_for(now), "half written");
        note.leave().unwrap();
        note.clear();
        note.clear();
        assert!(!note.is_for(now), "a window is there again");
    }
}
