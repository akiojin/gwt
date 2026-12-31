//! The projects and tasks the navigation on the left of every page lists
//! (project-per-browser-tab FR-043, FR-044).

use gwt::{
    overall_pm::home::PmState,
    project_pictures,
    protocol::ProjectOwnerHealthState,
    task_state::{is_recent, QueueFacts, TaskAgent, TaskPause, TaskRow, TaskStanding, TaskState},
    MonitorInboxState, SideNextView, SidePmState, SideProjectView, SideTaskState, SideTaskView,
};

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

/// When the agent of a Session worked last, by its record.
fn worked_last(sessions_dir: &Path, session_id: &str) -> Option<u64> {
    let session =
        gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml"))).ok()?;
    let last = [
        Some(session.last_activity_at),
        session.last_hook_event_at,
        session.last_completed_stop_at,
    ];
    let last = last.into_iter().flatten().max()?;
    u64::try_from(last.timestamp_millis()).ok()
}

fn now_ms() -> u64 {
    u64::try_from(gwt_core::timestamp::UtcTimestamp::now().timestamp_millis()).unwrap_or(0)
}

/// How the tasks of one project stood when its pages heard of them last.
pub(crate) type Standings = BTreeMap<u64, TaskStanding<'static>>;

/// What a project's pages have to change; `None` in it takes a task out.
type StandingsChange = Vec<(u64, Option<TaskStanding<'static>>)>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SideList {
    projects: Vec<SideProjectView>,
    tasks: Vec<SideTaskView>,
    pm: Option<SidePmState>,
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

/// Whether nobody works on it and nothing about it asks for a look: it waits
/// for its turn, a release, another task or another gwt. The Tasks screen has it.
fn waits_quietly(row: Option<TaskRow<'_>>, standing: &TaskStanding<'_>) -> bool {
    use MonitorInboxState as Row;
    let Some(row) = row else {
        return false;
    };
    match standing.state {
        TaskState::Queued => row.state == Row::Queued,
        TaskState::Stuck => {
            standing.pause.is_none()
                && matches!(
                    row.state,
                    Row::AwaitingMeasurement
                        | Row::AwaitingVerification
                        | Row::BlockedByClaim
                        | Row::BlockedByDependency
                )
        }
        _ => false,
    }
}

/// The agents of one task and the row that shows them.
#[derive(Default)]
struct IssueWork<'a> {
    agents: Vec<TaskAgent<'a>>,
    row: Option<usize>,
}

impl SideList {
    fn whole(&self) -> BackendEvent {
        BackendEvent::SideList {
            full: true,
            projects: self.projects.clone(),
            tasks: self.tasks.clone(),
            removed: Vec::new(),
            pm: self.pm,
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
        if let Some(unused) =
            before.filter(|name| !marks.pictures.values().any(|used| used == name))
        {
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
            let known = self.sent_standings.contains_key(&key);
            let told = self.sent_standings.entry(key.clone()).or_default();
            let (mut tasks, mut removed) = (Standings::new(), Vec::new());
            for (number, standing) in change {
                match standing {
                    Some(standing) => {
                        told.insert(number, standing.clone());
                        tasks.insert(number, standing);
                    }
                    None => {
                        told.remove(&number);
                        removed.push(number);
                    }
                }
            }
            events.push(OutboundEvent::project(
                key,
                BackendEvent::TaskStandings {
                    full: !known,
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
        let tasks = self.sent_standings.get(&context.project_key)?.clone();
        Some(OutboundEvent::reply(
            client_id,
            BackendEvent::TaskStandings {
                full: true,
                tasks,
                removed: Vec::new(),
            },
        ))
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
                    let at = worked_last(&sessions_dir, &session)?;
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
                let number = window.linked_issue_number;
                let issue = number.and_then(|number| issues.get(&number));
                let mut state = state;
                if let Some(number) = number {
                    let agent = self.task_agent(&id, status, rested, now_ms);
                    // The window of one without a process is a record.
                    if works && !agent.live {
                        state = SideTaskState::Stopped;
                    }
                    works_on.entry(number).or_default().agents.push(agent);
                }
                // The agent of a task that landed ended; nothing was stopped,
                // and how the agent ended says nothing about the task.
                if matches!(state, SideTaskState::Stopped | SideTaskState::Error)
                    && issue.is_some_and(|item| TaskRow::from(*item).landed())
                {
                    continue;
                }
                let work = number.and_then(|number| works_on.get_mut(&number));
                if let Some(row) = work.as_ref().and_then(|work| work.row) {
                    let task: &mut SideTaskView = &mut list.tasks[row];
                    task.recent |= recent;
                    // Two agents at rest: the later one says how the task
                    // ended. One stopped earlier said "stopped" for good.
                    let rests =
                        |state| matches!(state, SideTaskState::Stopped | SideTaskState::Idle);
                    let speaks = if rests(state) && rests(task.state) {
                        started > task.started_at_ms
                    } else {
                        state < task.state
                    };
                    if speaks {
                        task.state = state;
                        task.window_id = Some(id);
                    }
                    task.started_at_ms = task.started_at_ms.max(started);
                    continue;
                }
                match work {
                    Some(work) => work.row = Some(list.tasks.len()),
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
                });
            }
            // What the queue or a decision knows of a task without an agent.
            let noted = notes.into_iter().flat_map(|notes| &notes.decisions);
            for number in issues.keys().chain(noted) {
                works_on.entry(*number).or_default();
            }
            let told = self.sent_standings.get(key);
            let mut change = StandingsChange::new();
            let mut quiet = HashSet::new();
            let mut numbers: Vec<_> = works_on.iter().collect();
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
                        list.tasks.push(SideTaskView {
                            id: format!("{key}:{number}"),
                            project_key: key.to_string(),
                            issue_number: Some(number),
                            title: item.issue.title.clone(),
                            state,
                            recent: facts.recent() || !rests,
                            started_at_ms: None,
                            window_id: None,
                        });
                    }
                    continue;
                };
                if waits_quietly(row, &standing) {
                    quiet.insert(index);
                }
                if !facts.goes_on() && !work.agents.iter().any(|agent| agent.live) {
                    left.insert(index);
                }
                let task = &mut list.tasks[index];
                task.recent |= facts.recent();
                if let Some(own) = own {
                    task.state = own;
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
            let mut index = 0;
            list.tasks.retain(|_| {
                index += 1;
                !quiet.contains(&(index - 1))
            });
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
                    .any(|task| task.issue_number == Some(item.issue.number))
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
