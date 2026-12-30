//! The projects and tasks the navigation on the left of every page lists
//! (project-per-browser-tab FR-043, FR-044).

use gwt::{
    overall_pm::home::PmState, project_pictures, protocol::ProjectOwnerHealthState,
    MonitorInboxState, SideNextView, SidePmState, SideProjectView, SideTaskState, SideTaskView,
};

use super::*;

/// How many tasks in line each project sends: the list of projects shows the
/// first ones of all projects together.
const NEXT: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SideList {
    projects: Vec<SideProjectView>,
    tasks: Vec<SideTaskView>,
    pm: Option<SidePmState>,
}

/// Whether a PM worked in this window, also one that another took over from. An
/// agent's window is named after its branch, and this one is the PM's alone.
fn of_the_pm(window: &gwt::PersistedWindowState) -> bool {
    window.linked_issue_number.is_none() && window.title == gwt::pm_registry::PM_WORKTREE_BRANCH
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

/// What an Issue without an agent waits for, when it needs a look.
fn held_state(item: &gwt::SchedulerInboxItem) -> Option<SideTaskState> {
    match item.state {
        _ if item.own_checks > 0 => Some(SideTaskState::Waiting),
        MonitorInboxState::NeedsHuman if stopped_on_purpose(item) => Some(SideTaskState::Stopped),
        // gwt gave it up. The Project Manager looks at it first, and the person
        // only once a question is registered (decision-queue FR-019).
        MonitorInboxState::NeedsHuman => Some(SideTaskState::Paused),
        MonitorInboxState::LaunchFailed | MonitorInboxState::AgentFailed => {
            Some(SideTaskState::Error)
        }
        _ => None,
    }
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
    pub(super) fn side_list_change(&mut self) -> Option<OutboundEvent> {
        let now = self.side_list();
        let change = match &self.sent_side_list {
            Some(before) => now.since(before),
            None => Some(now.whole()),
        }?;
        self.sent_side_list = Some(now);
        Some(OutboundEvent::hub(change))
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
            let decided = self.waiting_decisions.tasks.get(&tab.project_root);
            let mut rows = HashMap::new();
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
                // A PM whose place another conversation took keeps its window.
                // It is no task, and nobody has to do anything about it.
                if of_the_pm(window) {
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
                let number = window.linked_issue_number;
                let issue = number.and_then(|number| issues.get(&number));
                // The agent of a task that landed ended; nothing was stopped.
                if state == SideTaskState::Stopped
                    && issue.is_some_and(|item| {
                        use MonitorInboxState::{Merged, Released};
                        matches!(item.state, Merged | Released)
                    })
                {
                    continue;
                }
                if let Some(row) = number.and_then(|number| rows.get(&number)) {
                    let task: &mut SideTaskView = &mut list.tasks[*row];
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
                if let Some(number) = number {
                    rows.insert(number, list.tasks.len());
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
                    started_at_ms: started,
                    window_id: Some(id),
                });
            }
            for item in inbox {
                let Some(state) = held_state(item) else {
                    continue;
                };
                if let Some(row) = rows.get(&item.issue.number) {
                    // gwt gave it up, and the window of its agent stays open.
                    let task = &mut list.tasks[*row];
                    if state == SideTaskState::Paused && task.state > state {
                        task.state = state;
                    }
                    continue;
                }
                rows.insert(item.issue.number, list.tasks.len());
                list.tasks.push(SideTaskView {
                    id: format!("{key}:{}", item.issue.number),
                    project_key: key.to_string(),
                    issue_number: Some(item.issue.number),
                    title: item.issue.title.clone(),
                    state,
                    started_at_ms: None,
                    window_id: None,
                });
            }
            // A decision waits for the person whatever the agent does meanwhile.
            for number in decided.into_iter().flatten() {
                if let Some(row) = rows.get(number) {
                    list.tasks[*row].state = SideTaskState::Waiting;
                    continue;
                }
                let Some(item) = issues.get(number) else {
                    continue;
                };
                list.tasks.push(SideTaskView {
                    id: format!("{key}:{number}"),
                    project_key: key.to_string(),
                    issue_number: Some(*number),
                    title: item.issue.title.clone(),
                    state: SideTaskState::Waiting,
                    started_at_ms: None,
                    window_id: None,
                });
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
            });
        }
        list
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
