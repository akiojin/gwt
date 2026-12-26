//! The projects and tasks the navigation on the left of every page lists
//! (project-per-browser-tab FR-043, FR-044).

use gwt::{
    overall_pm::home::PmState, protocol::ProjectOwnerHealthState, MonitorInboxState, SideNextView,
    SidePmState, SideProjectView, SideTaskState, SideTaskView,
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

fn state_of(status: WindowProcessStatus) -> SideTaskState {
    match status {
        WindowProcessStatus::Waiting => SideTaskState::Waiting,
        WindowProcessStatus::Error => SideTaskState::Error,
        WindowProcessStatus::Running | WindowProcessStatus::Starting => SideTaskState::Running,
        WindowProcessStatus::Stopped | WindowProcessStatus::Interrupted => SideTaskState::Stopped,
        WindowProcessStatus::Idle => SideTaskState::Idle,
    }
}

/// What an Issue without an agent waits for, when it needs a look.
fn held_state(state: MonitorInboxState) -> Option<SideTaskState> {
    match state {
        MonitorInboxState::NeedsHuman => Some(SideTaskState::Waiting),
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

impl AppRuntime {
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
        for tab in self.listed_tabs() {
            let Some(key) = self.project_key_for_tab(&tab.id) else {
                continue;
            };
            let first = list.tasks.len();
            let mut pm_error = false;
            let state = self.project_state_for_tab(&tab.id);
            let inbox = state.map(|state| state.issue_monitor_inbox_cache.borrow());
            let inbox = inbox
                .as_ref()
                .and_then(|inbox| inbox.as_deref())
                .unwrap_or_default();
            for window in &tab.workspace.persisted().windows {
                if !crate::runtime_support::window_is_agent_pane(window) {
                    continue;
                }
                let id = combined_window_id(&tab.id, &window.id);
                let status = self.window_status(&id).unwrap_or(window.status);
                if window.is_pm {
                    pm_error |= status == WindowProcessStatus::Error;
                    continue;
                }
                let state = state_of(status);
                let started = window.runtime_started_at_ms;
                let number = window.linked_issue_number;
                if let Some(task) = number.and_then(|number| {
                    list.tasks[first..]
                        .iter_mut()
                        .find(|task| task.issue_number == Some(number))
                }) {
                    if state < task.state {
                        task.state = state;
                        task.window_id = Some(id);
                    }
                    task.started_at_ms = task.started_at_ms.max(started);
                    continue;
                }
                let issue =
                    number.and_then(|number| inbox.iter().find(|item| item.issue.number == number));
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
            let at_work = list.tasks.len();
            for item in inbox {
                let Some(state) = held_state(item.state) else {
                    continue;
                };
                let number = Some(item.issue.number);
                if list.tasks[first..at_work]
                    .iter()
                    .any(|task| task.issue_number == number)
                {
                    continue;
                }
                list.tasks.push(SideTaskView {
                    id: format!("{key}:{}", item.issue.number),
                    project_key: key.to_string(),
                    issue_number: number,
                    title: item.issue.title.clone(),
                    state,
                    started_at_ms: None,
                    window_id: None,
                });
            }
            let next = self.next_in_line(tab, inbox, &list.tasks[first..]);
            let tasks = &list.tasks[first..];
            list.projects.push(SideProjectView {
                project_key: key.to_string(),
                title: tab.title.clone(),
                running: tasks
                    .iter()
                    .filter(|task| task.state == SideTaskState::Running)
                    .count(),
                error: tasks.iter().any(|task| task.state == SideTaskState::Error),
                pm_error,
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
        inbox: &[gwt::IssueMonitorInboxItem],
        shown: &[SideTaskView],
    ) -> Vec<SideNextView> {
        let starts_tasks = self.project_state_for_tab(&tab.id).is_some_and(|state| {
            let status = state.issue_monitor_status_cache.borrow();
            status.as_ref().is_some_and(|status| status.enabled)
        });
        // Finding the places asks the disk where the project is, so only a
        // project with tasks in line does it.
        let waits = |item: &&gwt::IssueMonitorInboxItem| {
            item.state == MonitorInboxState::Queued
                && !shown
                    .iter()
                    .any(|task| task.issue_number == Some(item.issue.number))
        };
        if !starts_tasks || !inbox.iter().any(|item| waits(&item)) {
            return Vec::new();
        }
        let positions = self
            .knowledge_monitor_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queue_positions(&tab.project_root);
        let mut next: Vec<_> = inbox
            .iter()
            .filter(waits)
            .filter_map(|item| {
                Some(SideNextView {
                    issue_number: item.issue.number,
                    title: item.issue.title.clone(),
                    position: *positions.get(&item.issue.number)?,
                })
            })
            .collect();
        next.sort_by_key(|item| item.position);
        next.truncate(NEXT);
        next
    }
}
