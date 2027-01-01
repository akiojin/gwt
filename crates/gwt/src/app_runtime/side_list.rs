//! The projects and tasks the navigation on the left of every page lists
//! (project-per-browser-tab FR-043, FR-044).

use gwt::{
    overall_pm::home::PmState, project_pictures, protocol::ProjectOwnerHealthState,
    MonitorInboxState, SideNextView, SidePmState, SideProjectView, SideTaskState, SideTaskView,
};

use gwt_config::pm_look::{PmIcon, PmLook};

use super::*;

/// How many tasks in line each project sends: the list of projects shows the
/// first ones of all projects together.
const NEXT: usize = 3;

/// How long something that ended is shown without being asked for
/// (project-per-browser-tab FR-052). `web/recent.js` has the same time for what
/// is no task.
pub(super) const RECENT_MS: u64 = 3 * 24 * 60 * 60 * 1000;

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

fn is_recent(at_ms: Option<u64>, now_ms: u64) -> bool {
    at_ms.is_some_and(|at| at.saturating_add(RECENT_MS) > now_ms)
}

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

/// The person or the Project Manager stopped it: it did not fail and asks for
/// nothing. The queue writes such a reason with these words in front.
fn stopped_on_purpose(item: &gwt::SchedulerInboxItem) -> bool {
    item.error_message
        .as_deref()
        .is_some_and(|reason| reason.starts_with("stopped: "))
}

/// The window of an earlier Project Manager, which no record names any more:
/// it worked on the branch that only a Project Manager has.
fn was_a_pm(window: &gwt::PersistedWindowState) -> bool {
    [Some(&window.title), window.dynamic_title_detail.as_ref()]
        .into_iter()
        .flatten()
        .any(|name| name == gwt::pm_registry::PM_WORKTREE_BRANCH)
}

/// What an Issue without an agent waits for, when it needs a look.
fn held_state(item: &gwt::SchedulerInboxItem) -> Option<SideTaskState> {
    match item.state {
        _ if item.own_checks > 0 => Some(SideTaskState::Waiting),
        MonitorInboxState::NeedsHuman
        | MonitorInboxState::LaunchFailed
        | MonitorInboxState::AgentFailed
            if stopped_on_purpose(item) =>
        {
            Some(SideTaskState::Stopped)
        }
        // gwt gave it up. The Project Manager looks at it first, and the person
        // only once a question is registered (decision-queue FR-019).
        MonitorInboxState::NeedsHuman => Some(SideTaskState::Paused),
        MonitorInboxState::LaunchFailed | MonitorInboxState::AgentFailed => {
            Some(SideTaskState::Error)
        }
        _ => None,
    }
}

/// What a task at rest is told as. A failure, or a task that gwt gave up, asks
/// for a look while it is new, or while the project starts tasks by itself and
/// gwt or its Project Manager goes on with it. After that it only stands still,
/// like one that somebody stopped (project-per-browser-tab FR-051).
fn at_rest(state: SideTaskState, held: bool, starts_tasks: bool, recent: bool) -> SideTaskState {
    match state {
        SideTaskState::Error | SideTaskState::Paused if !recent && !(held && starts_tasks) => {
            SideTaskState::Stopped
        }
        state => state,
    }
}

/// What the rules above need to know of a row beside what it shows.
#[derive(Default)]
struct RowFacts {
    /// An agent of it runs, waits or is ready for more.
    live: bool,
    /// The queue holds it: it failed or was given up.
    held: bool,
    /// Something happened to it lately.
    recent: bool,
    /// The agent whose commits count: one at work before one at rest, and of
    /// two the later one.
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
    pub(super) fn side_list_change(&mut self) -> Option<OutboundEvent> {
        let (now, rests) = self.read_side_list(now_ms());
        self.agent_rests = rests;
        self.ask_records_for_rests();
        let change = match &self.sent_side_list {
            Some(before) => now.since(before),
            None => Some(now.whole()),
        }?;
        self.sent_side_list = Some(now);
        Some(OutboundEvent::hub(change))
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
        self.side_list_change().into_iter().collect()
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
        self.read_side_list(now_ms()).0
    }

    /// The list, and when each agent it saw came to rest.
    fn read_side_list(&self, now_ms: u64) -> (SideList, HashMap<String, AgentRest>) {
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
            let decided = self.waiting_decisions.tasks.get(&tab.project_root);
            let mut rows = HashMap::new();
            let mut facts: Vec<RowFacts> = Vec::new();
            let (starts_tasks, ends) = self.queue_and_ends(tab);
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
                let recent = works || is_recent(rest.since_ms.max(started), now_ms);
                rests.insert(id.clone(), rest);
                let live = works || state == SideTaskState::Idle;
                let number = window.linked_issue_number;
                // A reviewer reads the work and commits nothing of its own.
                let commits_itself = !self.scheduler_review_dispatch_windows.contains(&id);
                let own_commits = (window.session_id.as_deref())
                    .filter(|_| commits_itself)
                    .and_then(|session| self.task_sites.commits_of(key, session));
                let issue = number.and_then(|number| issues.get(&number));
                // The agent of a task that landed ended; nothing was stopped,
                // and how the agent ended says nothing about the task.
                if matches!(state, SideTaskState::Stopped | SideTaskState::Error)
                    && issue.is_some_and(|item| {
                        use MonitorInboxState::{Merged, Released};
                        matches!(item.state, Merged | Released)
                    })
                {
                    continue;
                }
                if let Some(row) = number.and_then(|number| rows.get(&number)) {
                    let task: &mut SideTaskView = &mut list.tasks[*row];
                    let own: &mut RowFacts = &mut facts[*row - first];
                    own.live |= live;
                    own.recent |= recent;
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
                        task.agent_id = window.agent_id.clone();
                    }
                    task.started_at_ms = task.started_at_ms.max(started);
                    // What is not known of this one is not told of another.
                    let turn = Some((works, started));
                    if commits_itself && turn > own.counted {
                        (task.commits, own.counted) = (own_commits, turn);
                    }
                    continue;
                }
                if let Some(number) = number {
                    rows.insert(number, list.tasks.len());
                }
                facts.push(RowFacts {
                    live,
                    held: false,
                    recent,
                    counted: commits_itself.then_some((works, started)),
                });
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
            let ended_lately = |item: &gwt::SchedulerInboxItem| {
                is_recent(ends.get(&item.issue.number).copied(), now_ms)
            };
            for item in inbox {
                let Some(state) = held_state(item) else {
                    continue;
                };
                if let Some(row) = rows.get(&item.issue.number) {
                    // The queue knows how the task stands, and the window of
                    // its agent stays open: a stop also ends the agent, which
                    // then reads as an error.
                    let task = &mut list.tasks[*row];
                    let own: &mut RowFacts = &mut facts[*row - first];
                    own.held = state != SideTaskState::Stopped;
                    own.recent |= ended_lately(item);
                    let failed = task.state == SideTaskState::Error && !own.live;
                    let says_more = match state {
                        SideTaskState::Paused => task.state > state || failed,
                        SideTaskState::Stopped => failed,
                        _ => false,
                    };
                    if says_more {
                        task.state = state;
                    }
                    continue;
                }
                facts.push(RowFacts {
                    live: false,
                    held: state != SideTaskState::Stopped,
                    recent: ended_lately(item),
                    counted: None,
                });
                rows.insert(item.issue.number, list.tasks.len());
                list.tasks.push(SideTaskView {
                    id: format!("{key}:{}", item.issue.number),
                    project_key: key.to_string(),
                    issue_number: Some(item.issue.number),
                    title: item.issue.title.clone(),
                    state,
                    recent: false,
                    started_at_ms: None,
                    window_id: None,
                    agent_id: None,
                    labels: Vec::new(),
                    commits: None,
                    record: None,
                });
            }
            for (task, own) in list.tasks[first..].iter_mut().zip(&facts) {
                if !own.live {
                    task.state = at_rest(task.state, own.held, starts_tasks, own.recent);
                }
                let rests = matches!(task.state, SideTaskState::Stopped | SideTaskState::Idle);
                task.recent = own.recent || !rests;
            }
            // A decision waits for the person whatever the agent does meanwhile.
            for number in decided.into_iter().flatten() {
                if let Some(row) = rows.get(number) {
                    list.tasks[*row].state = SideTaskState::Waiting;
                    list.tasks[*row].recent = true;
                    continue;
                }
                let Some(item) = issues.get(number) else {
                    continue;
                };
                rows.insert(*number, list.tasks.len());
                list.tasks.push(SideTaskView {
                    id: format!("{key}:{number}"),
                    project_key: key.to_string(),
                    issue_number: Some(*number),
                    title: item.issue.title.clone(),
                    state: SideTaskState::Waiting,
                    recent: true,
                    started_at_ms: None,
                    window_id: None,
                    agent_id: None,
                    labels: Vec::new(),
                    commits: None,
                    record: None,
                });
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
                let row = rows.get(&issue.issue_number);
                if let Some(task) = row
                    .map(|row| &mut list.tasks[*row])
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

    /// Whether this project starts tasks by itself, and when each of its tasks
    /// was stopped or failed last. Reads no file: what is not known yet is no.
    fn queue_and_ends(&self, tab: &ProjectTabRuntime) -> (bool, HashMap<u64, u64>) {
        let status = self
            .project_state_for_tab(&tab.id)
            .map(|state| state.scheduler_status_cache.borrow());
        let Some(status) = status.as_deref().and_then(Option::as_ref) else {
            return Default::default();
        };
        let stops = (status.task_stops.iter()).map(|stop| (stop.issue_number, stop.at.as_deref()));
        let failures = (status.autonomous_issues.iter()).map(|issue| {
            let last = issue.tries.last();
            (issue.issue_number, last.map(|one| one.failed_at.as_str()))
        });
        let mut ends = HashMap::new();
        for (issue, at) in stops.chain(failures) {
            let at = at
                .and_then(gwt_core::timestamp::UtcTimestamp::parse_rfc3339)
                .and_then(|at| u64::try_from(at.timestamp_millis()).ok());
            if let Some(at) = at {
                let last = ends.entry(issue).or_insert(at);
                *last = at.max(*last);
            }
        }
        (status.enabled, ends)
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
