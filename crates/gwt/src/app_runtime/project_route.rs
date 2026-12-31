//! Issue #4538: per-project URL routing (`/p/<repo-hash>`) and the local
//! `gwt open <path>` control request.
//!
//! A browser tab resolves its Project from the URL, so the runtime must map a
//! ProjectKey back to a root: open Projects first, then Recent entries. Recent
//! keys are computed by a blocking worker because repository identity reads
//! Git metadata; the tao thread only consults the cache. No filesystem scan is
//! used to guess a root from an unknown hash (SPEC #3287 EC-003).

use super::*;

/// Outcome delivered to a `POST /internal/projects/open` caller.
pub(crate) type ProjectOpenOutcome =
    Result<gwt_core::repo_hash::ProjectKey, ProjectOpenControlFailure>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectOpenControlFailure {
    /// The path cannot be opened as a Project (HTTP 422).
    Rejected(String),
    /// The runtime could not complete this request (HTTP 503).
    Unavailable(String),
}

/// Single-use reply slot carried through `UserEvent`. `UserEvent` is `Clone`,
/// so the sender lives behind a shared take-once cell.
#[derive(Clone)]
pub(crate) struct ProjectOpenReply(
    Arc<Mutex<Option<tokio::sync::oneshot::Sender<ProjectOpenOutcome>>>>,
);

impl ProjectOpenReply {
    pub(crate) fn channel() -> (Self, tokio::sync::oneshot::Receiver<ProjectOpenOutcome>) {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        (Self(Arc::new(Mutex::new(Some(sender)))), receiver)
    }

    pub(crate) fn send(&self, outcome: ProjectOpenOutcome) {
        let sender = self.0.lock().ok().and_then(|mut slot| slot.take());
        if let Some(sender) = sender {
            let _ = sender.send(outcome);
        }
    }
}

impl std::fmt::Debug for ProjectOpenReply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ProjectOpenReply")
    }
}

/// A `/p/<hash>` client that is waiting for Recent keys before the runtime
/// can decide between auto-open and not-found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectRouteRequest {
    pub(crate) client_id: String,
    pub(crate) project_key: gwt_core::repo_hash::ProjectKey,
}

#[derive(Debug, Clone)]
pub(crate) struct RecentProjectKeysResolved {
    /// Path, key, and whether the folder was there to ask. The key of a
    /// folder that is not there only stands for its path.
    pub(crate) keys: Vec<(PathBuf, gwt_core::repo_hash::ProjectKey, bool)>,
    pub(crate) route: Option<ProjectRouteRequest>,
    /// The closed projects that are not at their place any more, when they were
    /// all looked at.
    pub(crate) gone: Option<HashSet<PathBuf>>,
}

#[derive(Debug, Default)]
pub(crate) struct ProjectRouteState {
    /// Recent path → ProjectKey, filled by the resolution worker and by every
    /// committed open.
    recent_keys: HashMap<PathBuf, gwt_core::repo_hash::ProjectKey>,
    gone: HashSet<PathBuf>,
    /// Control-open callers keyed by their project navigation request id.
    open_waiters: Vec<(u64, ProjectOpenReply)>,
}

impl ProjectRouteState {
    /// Closed projects that are not at their place keep the address they had.
    /// `left` are the places a project was found to have left just now.
    pub(super) fn at_startup(recent: &[gwt::RecentProjectEntry], left: &[PathBuf]) -> Self {
        let recent_keys = recent
            .iter()
            .filter(|entry| !entry.path.is_dir() || left.contains(&entry.path))
            .filter_map(|entry| Some((entry.path.clone(), saved_project_key(entry)?)))
            .collect();
        Self {
            recent_keys,
            ..Self::default()
        }
    }
}

/// The address a project had when its folder was last read.
fn saved_project_key(entry: &gwt::RecentProjectEntry) -> Option<gwt_core::repo_hash::ProjectKey> {
    gwt_core::repo_hash::ProjectKey::parse(entry.project_key.as_deref()?).ok()
}

impl AppRuntime {
    pub(crate) fn recent_project_key(
        &self,
        path: &Path,
    ) -> Option<&gwt_core::repo_hash::ProjectKey> {
        self.project_route.recent_keys.get(path)
    }

    pub(crate) fn remember_recent_project_key(
        &mut self,
        path: PathBuf,
        key: gwt_core::repo_hash::ProjectKey,
    ) {
        self.project_route.recent_keys.insert(path, key);
    }

    pub(crate) fn recent_folder_is_gone(&self, path: &Path) -> bool {
        self.project_route.gone.contains(path)
    }

    fn recent_projects_missing_keys(&self) -> Vec<gwt::RecentProjectEntry> {
        self.recent_projects
            .iter()
            .filter(|entry| !self.project_route.recent_keys.contains_key(&entry.path))
            .cloned()
            .collect()
    }

    fn recent_path_for_key(&self, key: &gwt_core::repo_hash::ProjectKey) -> Option<PathBuf> {
        self.recent_projects
            .iter()
            .find(|entry| self.project_route.recent_keys.get(&entry.path) == Some(key))
            .map(|entry| entry.path.clone())
    }

    /// project-list-screen FR-018: `listed` is false for a closed project that
    /// leaves the list. Its entry, its records and its page stay as they are,
    /// and opening it brings it back.
    pub(super) fn set_closed_project_listed_events(
        &mut self,
        key: &str,
        listed: bool,
    ) -> Vec<OutboundEvent> {
        let open = self
            .project_contexts()
            .iter()
            .any(|context| context.project_key.as_str() == key);
        let keys = &self.project_route.recent_keys;
        // Two folders of one repository are one project to the person.
        let mut changed = false;
        for entry in self.recent_projects.iter_mut().filter(|entry| {
            !open
                && keys
                    .get(&entry.path)
                    .is_some_and(|known| known.as_str() == key)
        }) {
            changed |= entry.off_list == listed;
            entry.off_list = !listed;
        }
        if changed {
            if let Err(error) = self.persist() {
                tracing::warn!(%error, "failed to persist the list of closed projects");
            }
        }
        // Also when nothing changed: the page that asked had an old list.
        vec![self.hub_state_broadcast()]
    }

    /// Resolve every uncached Recent key off the tao thread. Returns `false`
    /// when nothing needed resolving.
    fn spawn_recent_project_key_resolution(&self, route: Option<ProjectRouteRequest>) -> bool {
        let projects = self.recent_projects_missing_keys();
        if projects.is_empty() {
            return false;
        }
        let proxy = self.proxy.clone();
        self.blocking_tasks.spawn_reading(move || {
            let keys = projects
                .into_iter()
                .map(|project| {
                    let read = project.path.is_dir()
                        && !crate::runtime_support::recent_project_left(&project);
                    let saved = saved_project_key(&project).filter(|_| !read);
                    let key = saved.unwrap_or_else(|| {
                        gwt_core::paths::resolve_project_scope(&project.path).hash
                    });
                    (project.path, key, read)
                })
                .collect();
            proxy.send(UserEvent::RecentProjectKeysResolved(
                RecentProjectKeysResolved {
                    keys,
                    route,
                    gone: None,
                },
            ));
        });
        true
    }

    /// Hub hydration: Recent links need keys, so resolve the missing ones, and
    /// say which folders are not there any more.
    pub(crate) fn ensure_recent_project_keys(&self) {
        self.spawn_recent_project_key_resolution(None);
        let projects = self.recent_projects.clone();
        if projects.is_empty() {
            return;
        }
        let proxy = self.proxy.clone();
        self.blocking_tasks.spawn(move || {
            let gone = projects
                .into_iter()
                .filter(crate::runtime_support::recent_project_left)
                .map(|project| project.path)
                .collect();
            proxy.send(UserEvent::RecentProjectKeysResolved(
                RecentProjectKeysResolved {
                    keys: Vec::new(),
                    route: None,
                    gone: Some(gone),
                },
            ));
        });
    }

    /// `frontend_ready` from a `/p/<hash>` client whose Project is not open.
    pub(crate) fn unopened_project_route_events(
        &mut self,
        client_id: &str,
        key: &gwt_core::repo_hash::ProjectKey,
    ) -> Vec<OutboundEvent> {
        if let Some(path) = self.recent_path_for_key(key) {
            return self.open_project_route_events(key.clone(), path);
        }
        let route = ProjectRouteRequest {
            client_id: client_id.to_string(),
            project_key: key.clone(),
        };
        if self.spawn_recent_project_key_resolution(Some(route)) {
            return Vec::new();
        }
        vec![project_not_found_reply(client_id, key)]
    }

    pub(crate) fn handle_recent_project_keys_resolved(
        &mut self,
        resolved: RecentProjectKeysResolved,
    ) -> Vec<OutboundEvent> {
        if let Some(gone) = resolved.gone {
            if gone == self.project_route.gone {
                return Vec::new();
            }
            self.project_route.gone = gone;
            return vec![self.hub_state_broadcast()];
        }
        for (path, key, read) in resolved.keys {
            if read {
                if let Some(entry) = self
                    .recent_projects
                    .iter_mut()
                    .find(|entry| entry.path == path)
                {
                    entry.project_key = Some(key.to_string());
                }
            }
            self.project_route.recent_keys.insert(path, key);
        }
        let mut events = vec![self.hub_state_broadcast()];
        if let Some(route) = resolved.route {
            let already_open = self
                .project_contexts()
                .iter()
                .any(|context| context.project_key == route.project_key);
            if already_open {
                return events;
            }
            match self.recent_path_for_key(&route.project_key) {
                Some(path) => {
                    events.extend(self.open_project_route_events(route.project_key, path));
                }
                None => events.push(project_not_found_reply(
                    &route.client_id,
                    &route.project_key,
                )),
            }
        }
        events
    }

    /// Another open took this one's turn. A page keeps waiting only while that
    /// other open is for the same project.
    pub(super) fn superseded_project_route_events(
        &self,
        key: &gwt_core::repo_hash::ProjectKey,
        path: &Path,
    ) -> Vec<OutboundEvent> {
        let still_coming = self
            .project_contexts()
            .iter()
            .any(|context| context.project_key == *key)
            || self
                .pending_project_navigation
                .as_ref()
                .is_some_and(|request| {
                    matches!(&request.source, ProjectNavigationSource::Route { project_key, .. } if project_key == key)
                });
        if still_coming {
            return Vec::new();
        }
        let state = Some(gwt::ProjectFolderState::Superseded);
        self.unopened_folder_events(key, path, state, String::new())
    }

    /// What the pages at `key` are told when their project did not open. They
    /// asked for a project gwt knows, so they also hear where it looked.
    pub(super) fn unopened_folder_events(
        &self,
        key: &gwt_core::repo_hash::ProjectKey,
        path: &Path,
        state: Option<gwt::ProjectFolderState>,
        error: String,
    ) -> Vec<OutboundEvent> {
        let state = state.unwrap_or(gwt::ProjectFolderState::Failed);
        let title = self
            .recent_projects
            .iter()
            .find(|entry| entry.path == path)
            .map_or_else(
                || gwt::project_title_from_path(path),
                |entry| entry.title.clone(),
            );
        vec![OutboundEvent::project(
            key.clone(),
            BackendEvent::ProjectNotFound {
                project_key: key.to_string(),
                folder: Some(gwt::ProjectFolderView {
                    title,
                    path: gwt::home_path::shown(path),
                    detail: (state == gwt::ProjectFolderState::Failed).then_some(error),
                    state,
                }),
                moved_to: None,
            },
        )]
    }

    /// `POST /internal/projects/open`: open `path` through the async
    /// prepare/commit route and answer once the commit lands.
    pub(crate) fn control_project_open_events(
        &mut self,
        path: PathBuf,
        reply: ProjectOpenReply,
    ) -> Vec<OutboundEvent> {
        let events = self.open_project_path_events(path);
        match self.pending_project_navigation.as_ref() {
            Some(request) if events.is_empty() => {
                self.project_route.open_waiters.push((request.id, reply));
            }
            _ => reply.send(Err(ProjectOpenControlFailure::Unavailable(
                "project open could not start".to_string(),
            ))),
        }
        events
    }

    /// Settle the control-open caller (if any) of a prepared navigation.
    pub(crate) fn settle_project_open_waiter(
        &mut self,
        request_id: u64,
        outcome: ProjectOpenOutcome,
    ) {
        let waiters = std::mem::take(&mut self.project_route.open_waiters);
        for (id, reply) in waiters {
            if id == request_id {
                reply.send(outcome.clone());
            } else {
                self.project_route.open_waiters.push((id, reply));
            }
        }
    }
}

fn project_not_found_reply(
    client_id: &str,
    key: &gwt_core::repo_hash::ProjectKey,
) -> OutboundEvent {
    OutboundEvent::reply(
        client_id,
        BackendEvent::ProjectNotFound {
            project_key: key.to_string(),
            folder: None,
            moved_to: None,
        },
    )
}

/// A project whose folder was away had the address of its path. Its pages go
/// on to the address it has now that the folder could be read.
pub(super) fn moved_address_event(
    asked: &gwt_core::repo_hash::ProjectKey,
    opened: &gwt_core::repo_hash::ProjectKey,
) -> Option<OutboundEvent> {
    (asked != opened).then(|| {
        OutboundEvent::project(
            asked.clone(),
            BackendEvent::ProjectNotFound {
                project_key: asked.to_string(),
                folder: None,
                moved_to: Some(opened.to_string()),
            },
        )
    })
}
