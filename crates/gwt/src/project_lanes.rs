//! One lane for each open project in the gwtd of the whole terminal (Issue
//! #9051, SPEC core/terminal-gwtd). A lane reads its own project's scheduler
//! settings when it is asked to, and one that gets no answer from its files
//! holds up no other project.
//!
//! Nothing uses what the lanes read yet. The gwtd of each project still does
//! all of its work.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use gwt_lanes::{
    Decider, Event, Host, Keeper, Lane, NoErrand, Note, Notice, OpenError, Outbox, Outcome,
    Refused, Reply, Settings, What,
};
use serde::{Deserialize, Serialize};
use tokio::{sync::oneshot, time::Instant};

/// How long one look at all projects may take. A project that has not answered
/// by then is reported as such.
const LOOK_LIMIT: Duration = Duration::from_secs(3);

/// What the lane of one project answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSight {
    pub project_root: PathBuf,
    #[serde(flatten)]
    pub sight: Sight,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "sight", rename_all = "snake_case")]
pub enum Sight {
    /// The scheduler settings, as they are saved.
    Read {
        enabled: bool,
        /// The Issues in this computer's queue, in their saved order.
        waiting: Vec<u64>,
    },
    /// The settings are there and cannot be read.
    Unreadable { reason: String },
    /// No answer in time. The lane is still trying.
    NoAnswer,
    /// The lane does not serve just now.
    Closed { reason: String },
}

/// The lanes of the projects that at least one client has open.
#[derive(Default)]
pub(crate) struct ProjectLanes(Mutex<Open>);

#[derive(Default)]
struct Open {
    /// Made for the first project, so nothing runs until one is asked for.
    host: Option<Host>,
    lanes: BTreeMap<PathBuf, Lane<Overseer>>,
    wanted: BTreeMap<u64, BTreeSet<PathBuf>>,
}

impl ProjectLanes {
    /// Every project `client` has open, read now. The lanes of projects that
    /// nobody has open any more close.
    pub(crate) async fn look(
        &self,
        client: u64,
        project_roots: Vec<PathBuf>,
    ) -> io::Result<Vec<ProjectSight>> {
        let until = Instant::now() + LOOK_LIMIT;
        // All are asked before one is waited for.
        let asked = self.open().ask(client, project_roots)?;
        let mut sights = Vec::with_capacity(asked.len());
        for (project_root, answer) in asked {
            let sight = match answer {
                Ok(answer) => match tokio::time::timeout_at(until, answer).await {
                    Ok(Ok(sight)) => sight,
                    _ => Sight::NoAnswer,
                },
                Err(sight) => sight,
            };
            sights.push(ProjectSight {
                project_root,
                sight,
            });
        }
        Ok(sights)
    }

    pub(crate) fn forget(&self, client: u64) {
        let mut open = self.open();
        if open.wanted.remove(&client).is_some() {
            open.close_unwanted();
        }
    }

    fn open(&self) -> MutexGuard<'_, Open> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.open().host.is_some()
    }

    #[cfg(test)]
    pub(crate) fn names(&self) -> Vec<PathBuf> {
        self.open().lanes.keys().cloned().collect()
    }
}

/// An answer that is on its way, or the reason why there is none.
type Asked = Result<oneshot::Receiver<Sight>, Sight>;

impl Open {
    fn ask(
        &mut self,
        client: u64,
        project_roots: Vec<PathBuf>,
    ) -> io::Result<Vec<(PathBuf, Asked)>> {
        let project_roots: BTreeSet<_> = project_roots.into_iter().collect();
        self.wanted.insert(client, project_roots.clone());
        self.close_unwanted();
        if self.host.is_none() && !project_roots.is_empty() {
            self.host = Some(Host::new(Settings::default(), record)?);
        }
        Ok(project_roots
            .into_iter()
            .map(|root| {
                let asked = self.lane(&root).and_then(|lane| ask(&lane));
                (root, asked)
            })
            .collect())
    }

    fn lane(&mut self, root: &PathBuf) -> Result<Lane<Overseer>, Sight> {
        if let Some(lane) = self.lanes.get(root) {
            return Ok(lane.clone());
        }
        let closed = |reason: String| Sight::Closed { reason };
        let Some(host) = &self.host else {
            return Err(closed("no lane is open".into()));
        };
        let reader = Reader {
            project_root: root.clone(),
            environment: gwt_core::env::overrides(),
        };
        let lane = host
            .open(&root.to_string_lossy(), reader)
            .map_err(|error| match error {
                // Its last read has not come back.
                OpenError::AlreadyOpen => Sight::NoAnswer,
                OpenError::Thread(_) => closed(error.to_string()),
            })?;
        self.lanes.insert(root.clone(), lane.clone());
        Ok(lane)
    }

    fn close_unwanted(&mut self) {
        let wanted: BTreeSet<_> = self.wanted.values().flatten().collect();
        self.lanes.retain(|root, lane| {
            let keep = wanted.contains(root);
            if !keep {
                lane.stop();
            }
            keep
        });
    }
}

fn ask(lane: &Lane<Overseer>) -> Asked {
    let (sender, receiver) = oneshot::channel();
    lane.ask(Look, move |outcome| {
        let _ = sender.send(match outcome {
            Outcome::Answered(sight) => sight,
            // The lane started over. The next look asks it again.
            _ => Sight::NoAnswer,
        });
    })
    .map(|()| receiver)
    .map_err(|refused| match refused {
        Refused::Busy(_) | Refused::StorageStalled(_) => Sight::NoAnswer,
        Refused::Halted(_, reason) => Sight::Closed { reason },
        Refused::Stopped(_) => Sight::Closed {
            reason: "the lane is closing".into(),
        },
    })
}

fn record(note: Note) {
    let lane = note.lane;
    match note.what {
        What::StorageSlow => tracing::info!(lane, "a project's lane waits for its files"),
        What::StorageRecovered => tracing::info!(lane, "a project's lane goes on"),
        what => tracing::warn!(lane, ?what, "a project's lane has a problem"),
    }
}

struct Look;

/// Waits for the reader on behalf of everybody who asked.
#[derive(Default)]
struct Overseer {
    asking: Vec<Reply<Sight>>,
}

/// This lane has none.
enum NoNotice {}

impl Notice for NoNotice {
    type Key = ();
    fn key(&self) -> Self::Key {}
}

impl Decider for Overseer {
    type Order = Look;
    type Answer = Sight;
    type Notice = NoNotice;
    type Job = Look;
    type Done = Sight;
    type Errand = NoErrand;

    fn decide(&mut self, event: Event<Self>, out: &mut Outbox<Self>) {
        match event {
            Event::Order(Look, reply) => {
                // A read that is under way answers for all.
                if self.asking.is_empty() {
                    out.job(Look);
                }
                self.asking.push(reply);
            }
            Event::Done(sight) => {
                for reply in self.asking.drain(..) {
                    reply.answer(sight.clone());
                }
            }
            Event::Started { .. } | Event::Notice(_) | Event::Back(..) | Event::Stopping => {}
        }
    }
}

struct Reader {
    project_root: PathBuf,
    environment: gwt_core::env::EnvOverrides,
}

impl Keeper for Reader {
    type Decider = Overseer;

    fn load(&mut self) -> Result<Overseer, String> {
        Ok(Overseer::default())
    }

    fn run(&mut self, Look: Look) -> Sight {
        let _environment = self.environment.install();
        let path = crate::scheduler_prefs_path_for_repo_path(&self.project_root);
        match crate::load_scheduler_prefs(&path) {
            Ok(prefs) => Sight::Read {
                enabled: prefs.enabled,
                waiting: prefs
                    .terminal_queues
                    .get(&crate::process::current_hostname())
                    .map(|queue| queue.entries.iter().map(|entry| entry.number).collect())
                    .unwrap_or_default(),
            },
            Err(error) => Sight::Unreadable {
                reason: error.to_string(),
            },
        }
    }
}
