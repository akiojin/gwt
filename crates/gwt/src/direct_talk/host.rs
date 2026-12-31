//! Keeps the direct connections of the projects that are open, for as long as
//! gwt runs. While nobody pressed "Talk directly" it opens no key, no socket
//! and no letter.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use gwt_core::{sharing::git_mailbox::letters::LetterBox, timestamp::UtcTimestamp};
use gwt_github::client::{http::HttpIssueClient, ResolutionDeadline};
use str0m::Candidate;

use super::{
    agreement, introductions,
    keyring::Keyring,
    line::{Line, Place},
    seal::ComputerId,
    store::Other,
};
use crate::{
    board_discussions,
    board_read_receipts::project_store,
    mobile_host::sockets::{FixedUdp, HostSockets, DEFAULT_STUN},
};

/// How soon words that are written, and a press, are noticed.
const TICK: Duration = Duration::from_secs(1);
/// How often cards and introductions are looked after.
const CARE: Duration = Duration::from_secs(5);
/// After something that only time or a person can change.
const REST: Duration = Duration::from_secs(60);

/// What the screen shows of a project's connections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    /// The key of this computer, while it has one.
    pub key: Option<ComputerId>,
    pub connected: Vec<Other>,
    /// A letter came too late, so one of the clocks may be wrong.
    pub clocks_differ: Vec<Other>,
    pub problem: Option<String>,
}

#[derive(Default)]
struct Shared {
    projects: Vec<PathBuf>,
    shown: BTreeMap<PathBuf, Shown>,
    runs: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    projects: Vec::new(),
    shown: BTreeMap::new(),
    runs: false,
});

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn shown(root: &Path) -> Shown {
    shared().shown.get(root).cloned().unwrap_or_default()
}

/// These projects are open now. Connections of any other one end.
pub fn serve(projects: &[PathBuf]) {
    let mut shared = shared();
    shared.projects = projects.to_vec();
    if shared.runs || !projects.iter().any(|root| agreement::is_known(root)) {
        return;
    }
    shared.runs = std::thread::Builder::new()
        .name("gwt-direct-talk".into())
        .spawn(run)
        .inspect_err(|error| tracing::warn!(%error, "PMs cannot talk directly"))
        .is_ok();
}

fn run() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::warn!(%error, "PMs cannot talk directly");
            shared().runs = false;
            return;
        }
    };
    let work = async {
        let mut projects = HashMap::<PathBuf, Project>::new();
        loop {
            let open = shared().projects.clone();
            projects.retain(|root, _| open.contains(root));
            shared().shown.retain(|root, _| open.contains(root));
            for root in open {
                let project = projects.entry(root.clone()).or_insert_with(Project::new);
                let problem = project.tick(&root).await.err();
                if let Some(error) = &problem {
                    tracing::warn!(%error, "a project's direct connections rest");
                    project.stop();
                }
                let shown = project.shown(problem);
                shared().shown.insert(root, shown);
            }
            tokio::time::sleep(TICK).await;
        }
    };
    tokio::task::LocalSet::new().block_on(&runtime, work);
}

struct Project {
    line: Option<(Line<ThisComputer>, Keyring)>,
    care: Instant,
    look: Instant,
    problem: Option<String>,
}

impl Project {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            line: None,
            care: now,
            look: now,
            problem: None,
        }
    }

    /// Everything of this project closes, and nothing is tried for a while.
    fn stop(&mut self) {
        self.line = None;
        self.care = Instant::now() + REST;
    }

    fn shown(&mut self, problem: Option<io::Error>) -> Shown {
        if let Some(problem) = problem {
            self.problem = Some(problem.to_string());
        }
        let mut shown = Shown {
            problem: self.problem.clone(),
            ..Shown::default()
        };
        if let Some((line, keyring)) = &self.line {
            shown.key = Some(keyring.key.id());
            shown.connected = line.connected();
            shown.clocks_differ = line.clocks_differ();
        }
        shown
    }

    async fn tick(&mut self, root: &Path) -> io::Result<()> {
        let now = Instant::now();
        if now >= self.care {
            self.care = now + CARE;
            self.take_care(root)?;
        }
        let Some((line, keyring)) = &mut self.line else {
            return Ok(());
        };
        if Instant::now() >= self.look || line.has_words() {
            let pause = line.turn(keyring).await?;
            self.look = Instant::now() + pause;
        }
        Ok(())
    }

    fn take_care(&mut self, root: &Path) -> io::Result<()> {
        self.problem = None;
        if !agreement::is_known(root) || !board_discussions::is_enabled(root) {
            self.line = None;
            return Ok(());
        }
        introductions::settle(root)?;
        if !agreement::is_wanted(root)? {
            // The next yes starts with a new key.
            if let Some((_, keyring)) = self.line.take() {
                keyring.forget().map_err(io::Error::other)?;
            } else if Keyring::exists(&home()?, &project_name(root)) {
                self.open_keyring(root)?
                    .forget()
                    .map_err(io::Error::other)?;
            }
            return Ok(());
        }
        let Some(here) = introductions::here(root) else {
            self.line = None;
            return Ok(());
        };
        if self.line.is_none() {
            let keyring = self.open_keyring(root)?;
            agreement::this_is(root, keyring.key.id())?;
            let remote = gwt_core::repo_hash::repository_local_origin(root)
                .ok_or_else(|| io::Error::other("the project has no GitHub repository"))?;
            let store = project_store(root).join("project-state/direct-letters");
            let letters = LetterBox::new(store, &remote);
            // What is left of the ones that were read is of no use.
            if let Err(error) = letters.empty() {
                tracing::warn!(%error, "the letters could not be cleared");
            }
            let line = Line::new(
                root.to_path_buf(),
                here.account.clone(),
                here.repository.clone(),
                letters,
                Arc::new(ThisComputer {
                    root: root.to_path_buf(),
                }),
            );
            self.line = Some((line, keyring));
        }
        let (_, keyring) = self.line.as_ref().expect("it was just opened");
        let key = keyring.key.id();
        if agreement::own(root)?.1.contains(&key) {
            // Taken back, here or from another computer of this person. A new
            // key would undo that, so it needs a press on this computer.
            self.line = None;
            return agreement::end_all(root, UtcTimestamp::now());
        }
        introductions::tell(root, &here, &key)
    }

    fn open_keyring(&self, root: &Path) -> io::Result<Keyring> {
        Keyring::open(&home()?, &project_name(root)).map_err(io::Error::other)
    }
}

fn home() -> io::Result<PathBuf> {
    gwt_config::home::user_home().ok_or_else(|| io::Error::other("the home folder is unknown"))
}

fn project_name(root: &Path) -> String {
    gwt_core::paths::project_scope_hash(root).to_string()
}

fn stun() -> Vec<String> {
    DEFAULT_STUN.iter().map(ToString::to_string).collect()
}

struct ThisComputer {
    root: PathBuf,
}

impl Place for ThisComputer {
    async fn sockets(&self) -> io::Result<(HostSockets, Vec<Candidate>, Vec<IpAddr>)> {
        // Never the port that phones come in by.
        let (sockets, _) = HostSockets::bind_routed(&Arc::new(FixedUdp::default())).await?;
        let candidates = sockets.candidates(&stun()).await;
        let here = candidates.iter().map(|at| at.addr().ip()).collect();
        Ok((sockets, candidates, here))
    }

    async fn keep_open(&self, sockets: &HostSockets) {
        // Asking again is what keeps it open. The answer is known.
        sockets.candidates(&stun()).await;
    }

    fn stands(&self, comment: &str) -> Result<bool, String> {
        let origin = gwt_core::repo_hash::repository_local_origin(&self.root);
        let (owner, repo) = origin
            .and_then(|origin| crate::scheduler_worker::parse_github_remote_url(&origin))
            .ok_or("the project has no GitHub repository")?;
        let deadline = ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(30));
        HttpIssueClient::from_gh_auth_with_deadline(&owner, &repo, &deadline)
            .and_then(|client| client.is_as_written(comment))
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::ScopedGwtHome;

    use super::*;
    use crate::request_task_sharing::{people, questions};

    struct Here {
        home: tempfile::TempDir,
        _home: ScopedGwtHome,
        project: tempfile::TempDir,
        state: Project,
    }

    impl Here {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let _home = ScopedGwtHome::set(home.path());
            let project = tempfile::tempdir().unwrap();
            board_discussions::turn_on_for_test(project.path());
            questions::set_person(project.path(), "mio", true).unwrap();
            Self {
                home,
                _home,
                project,
                state: Project::new(),
            }
        }

        fn wants_mio(&self, wanted: bool) {
            let now = UtcTimestamp::now();
            agreement::set_wanted(self.project.path(), "mio", wanted, now).unwrap();
        }

        fn care(&mut self) -> Option<ComputerId> {
            self.state.take_care(self.project.path()).unwrap();
            self.state.shown(None).key
        }

        fn has_a_key(&self) -> bool {
            Keyring::exists(self.home.path(), &project_name(self.project.path()))
        }
    }

    #[test]
    fn a_key_is_there_only_while_the_person_wants_somebody() {
        let mut here = Here::new();
        assert_eq!(here.care(), None);
        assert!(!here.home.path().join(".gwt/direct").exists());

        here.wants_mio(true);
        assert_eq!(here.care(), None, "GitHub did not say who this is");
        board_discussions::seen_by_for_test(here.project.path(), "PRIVATE");
        people::remember_me(here.project.path(), "sota");
        let key = here.care().unwrap();
        assert_eq!(here.care(), Some(key));

        // Also after gwt was closed in between.
        here.state = Project::new();
        here.wants_mio(false);
        assert_eq!(here.care(), None);
        assert!(!here.has_a_key());
        here.wants_mio(true);
        assert_ne!(here.care().unwrap(), key);
    }

    #[test]
    fn a_computer_that_was_taken_back_stops_until_the_next_press() {
        let mut here = Here::new();
        board_discussions::seen_by_for_test(here.project.path(), "PRIVATE");
        people::remember_me(here.project.path(), "sota");
        here.wants_mio(true);
        let key = here.care().unwrap();
        agreement::own_is_gone(here.project.path(), &key).unwrap();
        assert_eq!(here.care(), None);
        assert_eq!(here.care(), None);
        assert!(!here.has_a_key());
        assert!(!agreement::is_wanted(here.project.path()).unwrap());
    }

    #[test]
    fn another_gwt_with_the_key_is_a_problem_that_is_shown() {
        let mut here = Here::new();
        board_discussions::seen_by_for_test(here.project.path(), "PRIVATE");
        people::remember_me(here.project.path(), "sota");
        here.wants_mio(true);
        here.care().unwrap();
        let mut second = Project::new();
        let problem = second.take_care(here.project.path()).unwrap_err();
        assert!(second.shown(Some(problem)).problem.is_some());
    }
}
