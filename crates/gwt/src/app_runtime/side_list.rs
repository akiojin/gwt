//! The projects and tasks the navigation on the left of every page lists
//! (project-per-browser-tab FR-043, FR-044).

use gwt::{
    overall_pm::home::PmState,
    project_pictures,
    protocol::ProjectOwnerHealthState,
    task_state::{is_recent, QueueFacts, TaskAgent, TaskPause, TaskRow, TaskStanding, TaskState},
    MonitorInboxState, SideNextView, SidePmState, SideProjectView, SideTaskState, SideTaskView,
};

use gwt_config::pm_look::{PmIcon, PmLook};

use super::*;

/// How many tasks in line each project sends: the list of projects shows the
/// first ones of all projects together.
const NEXT: usize = 3;

/// Whether an agent worked when the list was read last, and when it came to
/// rest after that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentRest {
    works: bool,
    pub(crate) since_ms: Option<u64>,
    /// The Session it was of. Another one in the same window has its own time.
    session_id: Option<String>,
    record: RestRecord,
}

/// An agent that rested before this gwt saw it work: the record of its Session
/// says since when. It is read once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestRecord {
    ToRead,
    Asked,
    /// Its time is known, or nobody can say it.
    Settled,
}

impl AgentRest {
    fn after(before: Option<&Self>, works: bool, session_id: Option<&str>, now_ms: u64) -> Self {
        let (since_ms, record) = match before {
            _ if works => (None, RestRecord::Settled),
            Some(before) if before.works => (Some(now_ms), RestRecord::Settled),
            Some(before) if session_id.is_none() || before.session_id.as_deref() == session_id => {
                return before.clone()
            }
            // Until the record of another Session answers, the old time holds.
            before => (
                before.and_then(|before| before.since_ms),
                match session_id {
                    Some(_) => RestRecord::ToRead,
                    None => RestRecord::Settled,
                },
            ),
        };
        Self {
            works,
            since_ms,
            session_id: session_id.map(str::to_string),
            record,
        }
    }
}

fn now_ms() -> u64 {
    u64::try_from(gwt_core::timestamp::UtcTimestamp::now().timestamp_millis()).unwrap_or(0)
}

/// How the tasks of one project stood when its pages heard of them last.
#[derive(Default)]
pub(crate) struct Standings {
    revision: u64,
    tasks: BTreeMap<u64, TaskStanding<'static>>,
}

/// What a project's pages have to change; `None` in it takes a task out.
type StandingsChange = Vec<(u64, Option<TaskStanding<'static>>)>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SideList {
    projects: Vec<SideProjectView>,
    tasks: Vec<SideTaskView>,
    pm: Option<SidePmState>,
    pm_look: gwt::pm_look::PmLookView,
}

/// `asks` is whether a window that waits asks the person for something.
fn state_of(status: WindowProcessStatus, asks: impl FnOnce() -> bool) -> SideTaskState {
    match status {
        WindowProcessStatus::Waiting if asks() => SideTaskState::Waiting,
        WindowProcessStatus::Waiting => SideTaskState::Paused,
        WindowProcessStatus::Error => SideTaskState::Error,
        WindowProcessStatus::Running | WindowProcessStatus::Starting => SideTaskState::Running,
        WindowProcessStatus::Stopped | WindowProcessStatus::Interrupted => SideTaskState::Stopped,
        WindowProcessStatus::Idle => SideTaskState::Idle,
    }
}

/// The window of an earlier Project Manager, which no record names any more:
/// it worked on the branch that only a Project Manager has.
fn was_a_pm(window: &gwt::PersistedWindowState) -> bool {
    [Some(&window.title), window.dynamic_title_detail.as_ref()]
        .into_iter()
        .flatten()
        .any(|name| name == gwt::pm_registry::PM_WORKTREE_BRANCH)
}

/// The task's own state in the navigation, where that says more than how its
/// windows stand. `None` for one that waits for its turn, is done or has no
/// place in the queue.
fn told_by(standing: &TaskStanding<'_>) -> Option<SideTaskState> {
    Some(match (standing.state, standing.pause) {
        (TaskState::NeedsYou, _) => SideTaskState::Waiting,
        (TaskState::Error, _) => SideTaskState::Error,
        (TaskState::Running, Some(TaskPause::Idle)) => SideTaskState::Idle,
        (TaskState::Running, _) => SideTaskState::Running,
        (TaskState::Stuck, Some(TaskPause::Stopped)) => SideTaskState::Stopped,
        (TaskState::Stuck, _) => SideTaskState::Paused,
        (TaskState::Queued | TaskState::NotQueued | TaskState::Finished, _) => return None,
    })
}

/// The agents of one task and the row that shows them.
#[derive(Default)]
struct IssueWork<'a> {
    agents: Vec<TaskAgent<'a>>,
    row: Option<usize>,
    row_live: bool,
    /// Count commits from the active writer first, then the latest writer.
    counted: Option<(bool, Option<u64>)>,
}

impl SideList {
    fn whole(&self) -> BackendEvent {
        BackendEvent::SideList {
            full: true,
            projects: self.projects.clone(),
            tasks: self.tasks.clone(),
            removed: Vec::new(),
            pm: self.pm,
            pm_look: self.pm_look.clone(),
        }
    }

    /// What brings a page from `before` to this list; `None` without a change.
    fn since(&self, before: &Self) -> Option<BackendEvent> {
        if self == before {
            return None;
        }
        let same_projects = self.projects.len() == before.projects.len()
            && self
                .projects
                .iter()
                .zip(&before.projects)
                .all(|(now, then)| now.project_key == then.project_key);
        if !same_projects {
            return Some(self.whole());
        }
        let had: HashMap<_, _> = before.tasks.iter().map(|task| (&task.id, task)).collect();
        let has: HashSet<_> = self.tasks.iter().map(|task| &task.id).collect();
        Some(BackendEvent::SideList {
            full: false,
            projects: self
                .projects
                .iter()
                .zip(&before.projects)
                .filter(|(now, then)| now != then)
                .map(|(now, _)| now.clone())
                .collect(),
            tasks: self
                .tasks
                .iter()
                .filter(|task| had.get(&task.id) != Some(task))
                .cloned()
                .collect(),
            removed: before
                .tasks
                .iter()
                .filter(|task| !has.contains(&task.id))
                .map(|task| task.id.clone())
                .collect(),
            pm: self.pm,
            pm_look: self.pm_look.clone(),
        })
    }
}

/// What people chose, by project key.
#[derive(Default)]
pub(crate) struct ProjectMarks {
    letters: BTreeMap<String, String>,
    /// The names of gwt's copies.
    pictures: BTreeMap<String, String>,
}

/// A mark as it is saved: up to two letters, or one emoji, which can be several
/// code points long.
fn cleaned_mark(mark: &str) -> Result<String, &'static str> {
    let mark = mark.trim().to_uppercase();
    let letters = mark.chars().filter(|c| c.is_alphanumeric()).count();
    let refused = mark.is_empty()
        || letters > 2
        || mark.chars().count() > 12
        || mark.chars().any(|c| c.is_control() || c.is_whitespace());
    if refused {
        return Err("A mark is up to two letters, or one emoji.");
    }
    Ok(mark)
}

impl AppRuntime {
    /// The marks people chose. Read once; this process is the only writer.
    fn project_marks(&self) -> &ProjectMarks {
        self.project_marks.get_or_init(|| {
            gwt_config::Settings::load_from_path(&gwt_core::paths::gwt_config_path())
                .map(|settings| ProjectMarks {
                    letters: settings.project_marks,
                    pictures: settings.project_pictures,
                })
                .unwrap_or_default()
        })
    }

    /// What the PM is called and drawn as. Read once, like the marks: until a
    /// person chose, it is what an earlier version registered.
    pub(super) fn pm_look(&self) -> &PmLook {
        self.pm_look.get_or_init(|| {
            let path = gwt_core::paths::gwt_config_path();
            let chosen = match gwt_config::Settings::load_from_path(&path) {
                Ok(settings) => settings.pm_look,
                Err(_) if !path.exists() => None,
                // What a person chose cannot be read, so nothing older either.
                Err(_) => return PmLook::default(),
            };
            chosen.unwrap_or_else(|| {
                let open: Vec<_> = (self.listed_tabs())
                    .filter_map(|tab| self.project_key_for_tab(&tab.id).cloned())
                    .collect();
                let registered = gwt::agent_registry::SessionMemberSnapshot::load()
                    .ok()
                    .and_then(|registry| {
                        let designation = gwt::first_run_setup::load_designation().ok()?;
                        registry.home_pm(designation, &open)
                    });
                gwt::pm_look::inherited(&project_pictures::directory(), registered)
            })
        })
    }

    pub(super) fn set_pm_look_events(
        &mut self,
        client_id: &str,
        name: Option<&str>,
        icon: Option<gwt::pm_look::PmIconChoice>,
    ) -> Vec<OutboundEvent> {
        let error = self.save_pm_look(name, icon).err();
        let saved = error.is_none();
        let mut events = vec![OutboundEvent::reply(
            client_id,
            BackendEvent::PmLook { error },
        )];
        if saved {
            events.extend(self.side_list_change());
        }
        events
    }

    fn save_pm_look(
        &mut self,
        name: Option<&str>,
        icon: Option<gwt::pm_look::PmIconChoice>,
    ) -> Result<(), String> {
        let directory = project_pictures::directory();
        let shown = self.pm_look().clone();
        let name = name.map(gwt::pm_look::cleaned_name).transpose()?;
        let icon = icon
            .map(|icon| gwt::pm_look::kept_icon(&directory, icon))
            .transpose()?;
        let (mut before, mut look) = (shown.clone(), shown.clone());
        let saved =
            gwt_config::Settings::update_at_path(&gwt_core::paths::gwt_config_path(), |settings| {
                before = settings.pm_look.clone().unwrap_or(shown);
                look = PmLook {
                    name: name.unwrap_or_else(|| before.name.clone()),
                    icon: icon.clone().unwrap_or_else(|| before.icon.clone()),
                };
                settings.pm_look = Some(look.clone());
                Ok(())
            });
        // A picture that is no longer used, or was kept for nothing.
        let (left, kept) = match &saved {
            Ok(_) => (Some(&before.icon), &look.icon),
            Err(_) => (icon.as_ref(), &self.pm_look().icon),
        };
        if let Some(PmIcon::Picture { file }) = left.filter(|left| *left != kept) {
            if !(self.project_marks().pictures.values()).any(|used| used == file) {
                project_pictures::forget(&directory, file);
            }
        }
        saved.map_err(|error| error.to_string())?;
        self.pm_look = look.into();
        Ok(())
    }

    pub(super) fn set_project_mark_events(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        mark: Option<&str>,
        picture: Option<&str>,
    ) -> Vec<OutboundEvent> {
        let error = self
            .save_project_mark(context.project_key.as_str(), mark, picture)
            .err();
        let saved = error.is_none();
        let mut events = vec![OutboundEvent::reply(
            client_id,
            BackendEvent::ProjectMark { error },
        )];
        if saved {
            events.extend(self.side_list_change());
        }
        events
    }

    /// The pictures of the repository are read beside the event loop.
    pub(super) fn project_pictures_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
    ) -> Vec<OutboundEvent> {
        let answer = |found: Result<Vec<_>, String>| match found {
            Ok(pictures) => BackendEvent::ProjectPictures {
                pictures,
                error: None,
            },
            Err(error) => BackendEvent::ProjectPictures {
                pictures: Vec::new(),
                error: Some(error),
            },
        };
        let (root, client) = (context.project_root.clone(), client_id.clone());
        let proxy = self.proxy.for_project(context.clone());
        let started = self.blocking_tasks.try_spawn_reading(move || {
            let event = answer(project_pictures::in_repository(&root));
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                client, event,
            )]));
        });
        match started {
            Ok(()) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(client_id, answer(Err(error)))],
        }
    }

    /// Read, or with `change` choose, the branch this project's work starts
    /// from (workspace-initialization FR-070). Git answers beside the event loop.
    pub(super) fn project_base_branch_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        change: Option<Option<String>>,
    ) -> Vec<OutboundEvent> {
        // A task that runs was told where to deliver, and is checked against it.
        let running = self
            .project_autonomy_view(context)
            .map(|view| view.active_agents > 0);
        let answer = move |root: &Path, error: Option<String>| BackendEvent::ProjectBaseBranch {
            branch: gwt_git::known_integration_base_branch(root),
            automatic: gwt_git::automatic_base_branch(root),
            branches: gwt_git::base_branch_choices(root),
            tasks_running: running,
            error,
        };
        let (root, client) = (context.project_root.clone(), client_id.clone());
        let proxy = self.proxy.for_project(context.clone());
        let started = self.blocking_tasks.try_spawn(move || {
            let error = match change {
                Some(_) if running != Some(false) => {
                    Some("Tasks are running. Change the branch after they finish.".to_string())
                }
                Some(branch) => gwt_git::choose_base_branch(&root, branch.as_deref())
                    .err()
                    .map(|error| error.to_string()),
                None => None,
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                client,
                answer(&root, error),
            )]));
        });
        match started {
            Ok(()) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::ProjectBaseBranch {
                    branch: None,
                    automatic: None,
                    branches: Vec::new(),
                    tasks_running: running,
                    error: Some(error.to_string()),
                },
            )],
        }
    }

    fn save_project_mark(
        &mut self,
        key: &str,
        mark: Option<&str>,
        picture: Option<&str>,
    ) -> Result<(), String> {
        let mark = mark.map(cleaned_mark).transpose()?;
        if let Some(mark) = &mark {
            let taken = self
                .side_list()
                .projects
                .into_iter()
                .find(|other| other.project_key != key && other.mark.as_ref() == Some(mark));
            if let Some(other) = taken {
                return Err(format!("{} already has this mark.", other.title));
            }
        }
        let directory = project_pictures::directory();
        let of_the_pm = match &self.pm_look().icon {
            PmIcon::Picture { file } => Some(file.clone()),
            _ => None,
        };
        let picture = picture
            .map(|png| project_pictures::keep(&directory, png))
            .transpose()?;
        let before = self.project_marks().pictures.get(key).cloned();
        let marks =
            gwt_config::Settings::update_at_path(&gwt_core::paths::gwt_config_path(), |settings| {
                // The letters stay under a picture, for when it cannot be shown.
                if let Some(mark) = mark {
                    settings.project_marks.insert(key.to_string(), mark);
                } else if picture.is_none() {
                    settings.project_marks.remove(key);
                }
                match picture {
                    Some(name) => settings.project_pictures.insert(key.to_string(), name),
                    None => settings.project_pictures.remove(key),
                };
                Ok(ProjectMarks {
                    letters: settings.project_marks.clone(),
                    pictures: settings.project_pictures.clone(),
                })
            })
            .map_err(|error| error.to_string())?;
        if let Some(unused) = before.filter(|name| {
            Some(name) != of_the_pm.as_ref() && !marks.pictures.values().any(|used| used == name)
        }) {
            project_pictures::forget(&directory, &unused);
        }
        self.project_marks = marks.into();
        Ok(())
    }

    /// The change since the last one, for every page: each has a Hub connection
    /// of its own. Runs with the aggregates' paced refresh, so it adds no timer.
    pub(super) fn side_list_change(&mut self) -> Vec<OutboundEvent> {
        let mut changes = Vec::new();
        let (now, rests) = self.read_side_list(now_ms(), Some(&mut changes));
        self.agent_rests = rests;
        self.ask_records_for_rests();
        self.sent_standings
            .retain(|key, _| (now.projects.iter()).any(|open| open.project_key == key.as_str()));
        let mut events = self.standings_told(changes);
        let change = match &self.sent_side_list {
            Some(before) => now.since(before),
            None => Some(now.whole()),
        };
        if let Some(change) = change {
            self.sent_side_list = Some(now);
            events.push(OutboundEvent::hub(change));
        }
        events
    }

    /// Tell the pages of each project which of its tasks stand differently now.
    fn standings_told(
        &mut self,
        changes: Vec<(gwt_core::repo_hash::ProjectKey, StandingsChange)>,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::with_capacity(changes.len());
        for (key, change) in changes {
            let told = self.sent_standings.entry(key.clone()).or_default();
            told.revision += 1;
            let (mut tasks, mut removed) = (BTreeMap::new(), Vec::new());
            for (number, standing) in change {
                match standing {
                    Some(standing) => {
                        told.tasks.insert(number, standing.clone());
                        tasks.insert(number, standing);
                    }
                    None => {
                        told.tasks.remove(&number);
                        removed.push(number);
                    }
                }
            }
            events.push(OutboundEvent::project(
                key,
                BackendEvent::TaskStandings {
                    revision: told.revision,
                    full: told.revision == 1,
                    tasks,
                    removed,
                },
            ));
        }
        events
    }

    /// How all tasks of a project stand, for a page of it that just connected:
    /// what the others have, so that the changes that follow fit it as well.
    pub(super) fn task_standings_reply(
        &self,
        context: &ProjectContext,
        client_id: &str,
    ) -> Option<OutboundEvent> {
        let told = self.sent_standings.get(&context.project_key)?;
        Some(OutboundEvent::reply(
            client_id,
            BackendEvent::TaskStandings {
                revision: told.revision,
                full: true,
                tasks: told.tasks.clone(),
                removed: Vec::new(),
            },
        ))
    }

    /// How one task stands, as its pages heard last.
    pub(super) fn task_standing(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        issue: u64,
    ) -> Option<&TaskStanding<'static>> {
        self.sent_standings.get(project)?.tasks.get(&issue)
    }

    /// Read on a worker when the agents at rest since before this gwt started
    /// worked last: what failed an hour before a restart is still new.
    fn ask_records_for_rests(&mut self) {
        let asked = (self.agent_rests.iter_mut())
            .filter(|(_, rest)| rest.record == RestRecord::ToRead)
            .filter_map(|(id, rest)| {
                rest.record = RestRecord::Asked;
                Some((id.clone(), rest.session_id.clone()?))
            })
            .collect::<Vec<_>>();
        if asked.is_empty() {
            return;
        }
        let sessions_dir = self.sessions_dir.clone();
        let proxy = self.proxy.clone();
        let _ = self.blocking_tasks.try_spawn_reading(move || {
            let since = (asked.into_iter())
                .filter_map(|(id, session)| {
                    let at = gwt::task_state::worked_last(&sessions_dir, &session)?;
                    Some((id, (session, at)))
                })
                .collect::<HashMap<_, _>>();
            if !since.is_empty() {
                proxy.send(UserEvent::AgentRestsRead(since));
            }
        });
    }

    /// The records answered. An agent that worked meanwhile has its own time,
    /// and so has another Session.
    pub(crate) fn agent_rests_read(
        &mut self,
        since: HashMap<String, (String, u64)>,
    ) -> Vec<OutboundEvent> {
        for (id, (session, at)) in since {
            if let Some(rest) = self.agent_rests.get_mut(&id) {
                if rest.record == RestRecord::Asked && rest.session_id.as_ref() == Some(&session) {
                    rest.record = RestRecord::Settled;
                    rest.since_ms = Some(at);
                }
            }
        }
        self.side_list_change()
    }

    /// The whole list for a page that just connected: the one the others have,
    /// so that the changes that follow fit it as well.
    pub(super) fn side_list_reply(&mut self, client_id: &str) -> OutboundEvent {
        if self.sent_side_list.is_none() {
            self.sent_side_list = Some(self.side_list());
        }
        let list = self.sent_side_list.as_ref().expect("the list was just set");
        OutboundEvent::reply(client_id, list.whole())
    }

    /// The tasks at work and the failures of each project, as the navigation
    /// counts them, for the menu of the tray. The notification pass renewed the
    /// list earlier in the same turn of the event loop.
    pub(super) fn side_list_counts(&self) -> HashMap<String, (usize, usize)> {
        let read;
        let list = match &self.sent_side_list {
            Some(list) => list,
            None => {
                read = self.side_list();
                &read
            }
        };
        let failed = |project: &SideProjectView| {
            let tasks = list.tasks.iter().filter(|task| {
                task.project_key == project.project_key && task.state == SideTaskState::Error
            });
            tasks.count() + usize::from(project.pm_error)
        };
        (list.projects.iter())
            .map(|project| {
                (
                    project.project_key.clone(),
                    (project.running, failed(project)),
                )
            })
            .collect()
    }

    /// The tasks of one open project, for its phone.
    pub(super) fn project_tasks(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
    ) -> Vec<SideTaskView> {
        let mut tasks = self.side_list().tasks;
        tasks.retain(|task| task.project_key == project.as_str());
        tasks
    }

    // The event loop must never wait for the session ledger.
    fn side_task_number(
        &self,
        tab: &ProjectTabRuntime,
        id: &str,
        window: &gwt::PersistedWindowState,
    ) -> Option<u64> {
        let pending = self.scheduler_pending_feedback_for_window(id, &tab.project_root);
        if pending.is_some_and(|context| context.pending_review_dispatch.is_some())
            && window.session_id.is_none()
        {
            return None;
        }
        Self::task_issue_number(window, pending, || {
            self.task_session_id(id, window)
                .and_then(|session| self.launch_wizard_cache.ready_session_by_id(session))
                .and_then(|session| session.linked_issue_number)
        })
    }

    /// Only the Issue can say whether a task outside the queue is finished.
    pub(super) fn tasks_out_of_the_queue(&self, tab: &ProjectTabRuntime) -> HashSet<u64> {
        let windows = &tab.workspace.persisted().windows;
        let mut numbers: HashSet<_> = windows
            .iter()
            .filter(|window| crate::runtime_support::window_is_agent_pane(window))
            .filter_map(|window| {
                let id = combined_window_id(&tab.id, &window.id);
                self.side_task_number(tab, &id, window)
            })
            .collect();
        if let Some(state) = self.project_state_for_tab(&tab.id) {
            for item in state
                .scheduler_inbox_cache
                .borrow()
                .as_deref()
                .unwrap_or(&[])
            {
                numbers.remove(&item.issue.number);
            }
        }
        numbers
    }

    fn side_list(&self) -> SideList {
        self.read_side_list(now_ms(), None).0
    }

    /// One agent of a task (work-item-model-unification FR-018). `rested_ms` is
    /// when it came to rest or started, whichever is later.
    fn task_agent(
        &self,
        id: &str,
        status: WindowProcessStatus,
        rested_ms: Option<u64>,
        now_ms: u64,
    ) -> TaskAgent<'_> {
        let detail = self.window_details.get(id).map(String::as_str);
        // One that waits for another account has no process meanwhile, and gwt
        // goes on with it. What an earlier run left waiting says nothing.
        let live = self.window_has_a_process(id)
            || status == WindowProcessStatus::Waiting
                && gwt::pm_hold::goes_on_without_its_process(detail);
        let works = live
            && matches!(
                status,
                WindowProcessStatus::Running
                    | WindowProcessStatus::Starting
                    | WindowProcessStatus::Waiting
            );
        TaskAgent::new(status, live, works || is_recent(rested_ms, now_ms), detail)
    }

    /// The same for the scheduler, which hears of every window.
    pub(super) fn observed_task_agent(
        &self,
        id: &str,
        window: &gwt::PersistedWindowState,
    ) -> TaskAgent<'static> {
        let status = self.window_status(id).unwrap_or(window.status);
        let rested = self.agent_rests.get(id).and_then(|rest| rest.since_ms);
        self.task_agent(
            id,
            status,
            rested.max(window.runtime_started_at_ms),
            now_ms(),
        )
        .into_owned()
    }

    /// The list, and when each agent it saw came to rest. `changes` gets what
    /// the pages of each project have to hear of their tasks.
    fn read_side_list(
        &self,
        now_ms: u64,
        mut changes: Option<&mut Vec<(gwt_core::repo_hash::ProjectKey, StandingsChange)>>,
    ) -> (SideList, HashMap<String, AgentRest>) {
        let mut rests = HashMap::with_capacity(self.agent_rests.len());
        let mut list = SideList {
            pm: self.overall_pm_now().map(|(state, window)| {
                let limit = window.is_some_and(|window| self.window_quota_wait(&window).is_some());
                match state {
                    _ if limit => SidePmState::Limit,
                    PmState::Running => SidePmState::Running,
                    PmState::Starting => SidePmState::Starting,
                    PmState::Stopped => SidePmState::Stopped,
                }
            }),
            pm_look: gwt::pm_look::view(self.pm_look()),
            ..SideList::default()
        };
        let marks = self.project_marks();
        for tab in self.listed_tabs() {
            let Some(key) = self.project_key_for_tab(&tab.id) else {
                continue;
            };
            let first = list.tasks.len();
            let mut pm_error = false;
            let state = self.project_state_for_tab(&tab.id);
            let inbox = state.map(|state| state.scheduler_inbox_cache.borrow());
            let inbox = inbox
                .as_ref()
                .and_then(|inbox| inbox.as_deref())
                .unwrap_or_default();
            // This runs on the event loop, and a project keeps hundreds of
            // windows and Issues: each is looked up, never searched for.
            let mut status_of = self.tab_window_status_reader(&tab.id);
            let mut issues = HashMap::with_capacity(inbox.len());
            for item in inbox {
                issues.entry(item.issue.number).or_insert(item);
            }
            let notes = self.waiting_decisions.tasks.get(&tab.project_root);
            let mut works_on: HashMap<u64, IssueWork> = HashMap::new();
            // The rows that nothing goes on with.
            let mut left = HashSet::new();
            let queue = {
                let status = state.map(|state| state.scheduler_status_cache.borrow());
                let status = status.as_deref().and_then(Option::as_ref);
                status.map(QueueFacts::from).unwrap_or_default()
            };
            let mut places = 0;
            let mut limits = Vec::new();
            for window in &tab.workspace.persisted().windows {
                if !crate::runtime_support::window_is_agent_pane(window) {
                    continue;
                }
                let id = combined_window_id(&tab.id, &window.id);
                let status = status_of(&id).unwrap_or(window.status);
                if self.window_is_pm(&tab.project_root, &id, window) {
                    pm_error |= status == WindowProcessStatus::Error;
                    continue;
                }
                // After the PM of now: it runs on the same branch.
                if was_a_pm(window) {
                    continue;
                }
                // The scheduler gives the place of a reviewer that is done to
                // the next one, although its window stays. A review that only
                // starts may be put off again, and the number would jump.
                let works = !matches!(
                    status,
                    WindowProcessStatus::Idle | WindowProcessStatus::Starting
                ) || !self.scheduler_review_dispatch_windows.contains(&id);
                places += usize::from(works && self.window_has_a_process(&id));
                if status == WindowProcessStatus::Waiting {
                    let detail = self.window_details.get(&id);
                    limits.extend(detail.and_then(|text| gwt::pm_limit::from_status_detail(text)));
                }
                let state = state_of(status, || self.window_asks_the_person(&id));
                let started = window.runtime_started_at_ms;
                let works = matches!(
                    status,
                    WindowProcessStatus::Running
                        | WindowProcessStatus::Starting
                        | WindowProcessStatus::Waiting
                );
                let rest = AgentRest::after(
                    self.agent_rests.get(&id),
                    works,
                    window.session_id.as_deref(),
                    now_ms,
                );
                let rested = rest.since_ms.max(started);
                let recent = works || is_recent(rested, now_ms);
                rests.insert(id.clone(), rest);
                let number = self.side_task_number(tab, &id, window);
                // A reviewer reads the work and commits nothing of its own.
                let commits_itself = !self.scheduler_review_dispatch_windows.contains(&id);
                let own_commits = (window.session_id.as_deref())
                    .filter(|_| commits_itself)
                    .and_then(|session| self.task_sites.commits_of(key, session));
                let issue = number.and_then(|number| issues.get(&number));
                let mut state = state;
                let agent = self.task_agent(&id, status, rested, now_ms);
                // The window of one without a process is a record.
                let live = agent.live;
                if works && !live {
                    state = SideTaskState::Stopped;
                }
                let mut work = number.map(|number| works_on.entry(number).or_default());
                if let Some(own) = &mut work {
                    own.agents.push(agent);
                }
                // The agent of a task that landed ended; nothing was stopped,
                // and how the agent ended says nothing about the task.
                if matches!(state, SideTaskState::Stopped | SideTaskState::Error)
                    && issue.is_some_and(|item| TaskRow::from(*item).landed())
                {
                    continue;
                }
                if let Some(IssueWork { row: Some(row), row_live, counted, .. }) = &mut work {
                    let row = *row;
                    let task: &mut SideTaskView = &mut list.tasks[row];
                    task.recent |= recent;
                    // Two agents at rest: the later one says how the task
                    // ended. One stopped earlier said "stopped" for good.
                    let rests =
                        |state| matches!(state, SideTaskState::Stopped | SideTaskState::Idle);
                    let speaks = if live != *row_live {
                        live
                    } else if rests(state) && rests(task.state) {
                        started > task.started_at_ms
                    } else {
                        state < task.state
                    };
                    if speaks {
                        *row_live = live;
                        task.state = state;
                        task.window_id = Some(id);
                        task.agent_id = window.agent_id.clone();
                    }
                    task.started_at_ms = task.started_at_ms.max(started);
                    // What is not known of this one is not told of another.
                    let turn = Some((works, started));
                    if commits_itself && turn > *counted {
                        (task.commits, *counted) = (own_commits, turn);
                    }
                    continue;
                }
                match work {
                    Some(work) => {
                        work.row = Some(list.tasks.len());
                        work.row_live = live;
                        work.counted = commits_itself.then_some((works, started));
                    }
                    None if !recent && state != SideTaskState::Idle => {
                        left.insert(list.tasks.len());
                    }
                    None => {}
                }
                list.tasks.push(SideTaskView {
                    id: match number {
                        Some(number) => format!("{key}:{number}"),
                        None => id.clone(),
                    },
                    project_key: key.to_string(),
                    issue_number: number,
                    title: match issue {
                        Some(item) => item.issue.title.clone(),
                        None => window
                            .purpose_title
                            .clone()
                            .unwrap_or_else(|| window.title.clone()),
                    },
                    state,
                    recent,
                    started_at_ms: started,
                    window_id: Some(id),
                    agent_id: window.agent_id.clone(),
                    labels: Vec::new(),
                    commits: own_commits,
                    record: None,
                });
            }
            // What the queue or a decision knows of a task without an agent.
            let decisions = notes.into_iter().flat_map(|notes| &notes.decisions);
            let blocked = notes.into_iter().flat_map(|notes| &notes.blocked)
                .filter(|(_, post)| is_recent(Some(post.at_ms), now_ms))
                .map(|(number, _)| number);
            for number in issues.keys().chain(decisions).chain(blocked) {
                works_on.entry(*number).or_default();
            }
            let told = self.sent_standings.get(key).map(|sent| &sent.tasks);
            let mut change = StandingsChange::new();
            let mut numbers: Vec<_> = works_on.iter_mut().collect();
            numbers.sort_by_key(|(number, _)| **number);
            for (&number, work) in numbers {
                let item = issues.get(&number).copied();
                let row = item.map(TaskRow::from);
                let facts = queue.of(number, row, &work.agents, notes, now_ms);
                let standing = TaskStanding::of(&facts);
                if told.and_then(|told| told.get(&number)) != Some(&standing) {
                    change.push((number, Some(standing.clone().into_owned())));
                }
                let own = told_by(&standing);
                let Some(index) = work.row else {
                    let asks = row.is_some_and(|row| {
                        row.held() || row.stopped_on_purpose() || row.own_checks > 0
                    });
                    let state = own.filter(|_| asks || facts.decision);
                    if let (Some(item), Some(state)) = (item, state) {
                        let rests = matches!(state, SideTaskState::Stopped | SideTaskState::Idle);
                        work.row = Some(list.tasks.len());
                        list.tasks.push(SideTaskView {
                            id: format!("{key}:{number}"),
                            project_key: key.to_string(),
                            issue_number: Some(number),
                            title: item.issue.title.clone(),
                            state,
                            recent: facts.recent() || !rests,
                            started_at_ms: None,
                            window_id: None,
                            agent_id: None,
                            labels: Vec::new(),
                            commits: None,
                            record: None,
                        });
                    }
                    continue;
                };
                let live = work.agents.iter().any(|agent| agent.live);
                if !facts.goes_on() && !live {
                    left.insert(index);
                }
                let task = &mut list.tasks[index];
                task.recent |= facts.recent();
                match own {
                    Some(own) => task.state = own,
                    // It waits for its turn again, whatever ended before.
                    None if !live && task.state == SideTaskState::Error => {
                        task.state = SideTaskState::Stopped;
                    }
                    None => {}
                }
            }
            if let Some(changes) = &mut changes {
                let gone = told.into_iter().flat_map(BTreeMap::keys);
                let gone = gone.filter(|number| !works_on.contains_key(number));
                change.extend(gone.map(|number| (*number, None)));
                if !change.is_empty() || told.is_none() {
                    changes.push((key.clone(), change));
                }
            }
            for (index, task) in list.tasks.iter_mut().enumerate().skip(first) {
                // A failure or a wait asks for a look while it is new. After
                // that it only stands still (project-per-browser-tab FR-051).
                if left.contains(&index)
                    && matches!(task.state, SideTaskState::Error | SideTaskState::Paused)
                {
                    task.state = SideTaskState::Stopped;
                }
                let rests = matches!(task.state, SideTaskState::Stopped | SideTaskState::Idle);
                task.recent |= !rests;
            }
            for task in &mut list.tasks[first..] {
                if !task.recent {
                    task.commits = None;
                    continue;
                }
                let issue = task.issue_number.and_then(|number| issues.get(&number));
                if let Some(item) = issue {
                    task.labels.clone_from(&item.issue.labels);
                    // After the change is in, the scheduler keeps no more of the
                    // task, while its agent still puts things in order.
                    use MonitorInboxState::{Merged, Released};
                    if matches!(item.state, Merged | Released) {
                        task.record = Some(Box::new(task_sites::landed()));
                    }
                }
            }
            let status = state.map(|state| state.scheduler_status_cache.borrow());
            let status = status.as_deref().and_then(Option::as_ref);
            for issue in status.map_or(&[][..], |status| &status.autonomous_issues) {
                let row = works_on.get(&issue.issue_number).and_then(|work| work.row);
                if let Some(task) = row
                    .map(|row| &mut list.tasks[row])
                    .filter(|task| task.recent)
                {
                    task.record = Some(Box::new(task_sites::record_of(issue)));
                }
            }
            let next = self.next_in_line(tab, inbox, &list.tasks[first..]);
            let tasks = &list.tasks[first..];
            let running = (tasks.iter())
                .filter(|task| task.state == SideTaskState::Running)
                .count();
            let limit = (running == 0 && !limits.is_empty()).then(|| gwt::pm_limit::PmLimit {
                returns_at: limits.iter().filter_map(|limit| limit.returns_at).min(),
            });
            list.projects.push(SideProjectView {
                project_key: key.to_string(),
                title: tab.title.clone(),
                mark: marks.letters.get(key.as_str()).cloned(),
                picture: marks
                    .pictures
                    .get(key.as_str())
                    .map(|name| project_pictures::address(name)),
                running,
                places,
                limit,
                error: tasks.iter().any(|task| task.state == SideTaskState::Error),
                pm_error,
                pm: self.pm_row(tab).map(|(row, _)| row.state),
                disconnected: state
                    .and_then(|state| state.project_owner_health.as_ref())
                    .is_some_and(|health| health.state == ProjectOwnerHealthState::Wedged),
                next,
                town: self.task_sites.town_of(&tab.project_root),
            });
        }
        (list, rests)
    }

    /// The first tasks in this project's line, while it starts tasks by
    /// itself. Reads no file: a state that is not known yet has none.
    fn next_in_line(
        &self,
        tab: &ProjectTabRuntime,
        inbox: &[gwt::SchedulerInboxItem],
        shown: &[SideTaskView],
    ) -> Vec<SideNextView> {
        let status = self
            .project_state_for_tab(&tab.id)
            .map(|state| state.scheduler_status_cache.borrow());
        let Some(status) = status.as_deref().and_then(Option::as_ref) else {
            return Vec::new();
        };
        let waits = |item: &&gwt::SchedulerInboxItem| {
            item.state == MonitorInboxState::Queued
                && !shown
                    .iter()
                    .any(|task| task.recent && task.issue_number == Some(item.issue.number))
        };
        if !status.enabled {
            return Vec::new();
        }
        let line = status.terminal_queue.iter().zip(1..);
        line.filter_map(|(entry, position)| {
            let item = inbox
                .iter()
                .find(|item| item.issue.number == entry.number && waits(item))?;
            Some(SideNextView {
                issue_number: entry.number,
                title: item.issue.title.clone(),
                position,
            })
        })
        .take(NEXT)
        .collect()
    }
}
