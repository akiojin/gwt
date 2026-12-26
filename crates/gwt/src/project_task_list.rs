//! The tasks of one project and their order, put together from the saved
//! records alone, and compared with the answer of the project's gwtd (Issue
//! #9051, SPEC core/terminal-gwtd). Nothing uses either answer yet.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use gwt_compare::{Report, Rules};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{MonitorInboxState, SchedulerAgentStatus, SchedulerConfig, SchedulerState};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    pub enabled: bool,
    /// The Issues in this computer's queue, in the order they are taken.
    pub waiting: Vec<u64>,
    /// How each known task stands, by its number.
    pub tasks: BTreeMap<u64, MonitorInboxState>,
}

impl TaskList {
    /// From the scheduler settings and the saved Issues. It writes nothing and
    /// asks neither GitHub nor a running process.
    pub(crate) fn from_records(project_root: &Path) -> Result<Self, String> {
        let path = crate::scheduler_prefs_path_for_repo_path(project_root);
        let prefs = crate::load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
        // Only the Issues that the scheduler has something to do with, not the
        // whole cache.
        let named: BTreeSet<u64> = prefs
            .terminal_queues
            .get(&crate::process::current_hostname())
            .into_iter()
            .flat_map(|queue| queue.entries.iter().map(|entry| entry.number))
            .chain(prefs.launched_issues.iter().map(|issue| issue.issue_number))
            .chain(prefs.failed_issues.iter().map(|issue| issue.issue_number))
            .chain(
                prefs
                    .autonomous_records
                    .iter()
                    .map(|record| record.issue_number),
            )
            .collect();
        let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
        let issues =
            crate::scheduler_worker::load_cached_scheduler_dependency_candidates_with_roots(
                &cache,
                named,
                |_| Ok(()),
            )?;
        let mut state = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        let repository = crate::scheduler_worker::configured_github_owner_and_repo(project_root);
        state.set_source_repository(
            repository
                .as_ref()
                .map(|(owner, name)| (owner.as_str(), name.as_str())),
        );
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        crate::scan_scheduler_candidates(&mut state, &issues, &now);
        Ok(Self::shown_by(&state.agent_status_at(&now)))
    }

    /// What the project's gwtd answers now. `None` when none is running.
    pub fn from_gwtd(project_root: &Path) -> Result<Option<Self>, String> {
        crate::daemon_publisher::read_scheduler_status(project_root)
            .map_err(|error| error.to_string())?
            .map(|status| {
                serde_json::from_value(status)
                    .map(|status| Self::shown_by(&status))
                    .map_err(|error| error.to_string())
            })
            .transpose()
    }

    fn shown_by(status: &SchedulerAgentStatus) -> Self {
        Self {
            enabled: status.enabled,
            waiting: status
                .gui_status
                .iter()
                .flat_map(|view| view.terminal_queue.iter().map(|entry| entry.number))
                .collect(),
            tasks: status
                .inbox
                .iter()
                .map(|row| (row.issue_number, row.state))
                .collect(),
        }
    }

    /// Compares the answer of the project's gwtd with this one, which was put
    /// together from the records.
    #[must_use]
    pub fn compared_with_gwtd(&self, gwtd: &Self) -> Report {
        let rules = Rules::new()
            .matched_by_in_order("waiting", "number")
            .named_by_content("tasks")
            .named_by_content("held_in_memory")
            .named_by_content("not_loaded")
            .intended(
                "held_in_memory",
                "the gwtd of the project knows this from the running process, and no record says it",
            )
            .intended(
                "not_loaded",
                "the gwtd of the project reads only the head of the queue",
            );
        // The queue is longer than what the gwtd loads, never the other way.
        let is_not_loaded =
            |number: &u64| self.waiting.contains(number) && gwtd.waiting.contains(number);
        gwt_compare::compare(
            &gwtd.document(self, |_| false),
            &self.document(gwtd, is_not_loaded),
            &rules,
        )
    }

    /// This answer, sorted by what the other one can know.
    fn document(&self, other: &Self, is_not_loaded: impl Fn(&u64) -> bool) -> serde_json::Value {
        let (mut tasks, mut held, mut not_loaded) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for (number, state) in &self.tasks {
            let place = match other.tasks.get(number) {
                Some(theirs) if only_in_memory(*state, *theirs) => &mut held,
                None if is_not_loaded(number) => &mut not_loaded,
                _ => &mut tasks,
            };
            place.insert(number.to_string(), *state);
        }
        let waiting: Vec<_> = self
            .waiting
            .iter()
            .map(|number| json!({ "number": number }))
            .collect();
        json!({
            "enabled": self.enabled,
            "waiting": waiting,
            "tasks": tasks,
            "held_in_memory": held,
            "not_loaded": not_loaded,
        })
    }
}

/// Whether these two differ only by what a running gwtd remembers: a claim of
/// somebody else, and that a launch failed before its agent began.
fn only_in_memory(one: MonitorInboxState, two: MonitorInboxState) -> bool {
    use MonitorInboxState::{AgentFailed, BlockedByClaim, LaunchFailed, Queued};
    matches!(
        (one, two),
        (BlockedByClaim, Queued)
            | (Queued, BlockedByClaim)
            | (LaunchFailed, AgentFailed)
            | (AgentFailed, LaunchFailed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use MonitorInboxState::{AgentFailed, BlockedByClaim, LaunchFailed, Launched, Queued};

    fn list(waiting: &[u64], tasks: &[(u64, MonitorInboxState)]) -> TaskList {
        TaskList {
            enabled: true,
            waiting: waiting.into(),
            tasks: tasks.iter().copied().collect(),
        }
    }

    /// A project whose queue holds 7, 3 and 9. Issue 3 waits for 7, and 9 is
    /// not in the cache. Issue 4 is cached, and nothing names it.
    fn project(root: &Path) -> SchedulerState {
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(root);
        for (number, body) in [(3, "Blocked-by: #7"), (4, ""), (7, "")] {
            gwt_github::Cache::new(cache.clone())
                .write_snapshot(&gwt_github::IssueSnapshot {
                    author_login: Some("o".into()),
                    number: gwt_github::IssueNumber(number),
                    title: format!("Issue {number}"),
                    body: body.into(),
                    labels: Vec::new(),
                    state: gwt_github::IssueState::Open,
                    updated_at: gwt_github::UpdatedAt::new("2026-12-26T00:00:00Z"),
                    comments: Vec::new(),
                })
                .unwrap();
        }
        let mut state = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                ..Default::default()
            },
        );
        state.terminal_queue_push(&[7, 3, 9], "owner", "2026-12-26T00:00:00Z");
        let prefs = crate::scheduler_prefs_path_for_repo_path(root);
        crate::save_scheduler_prefs(&prefs, &state.prefs()).unwrap();
        state
    }

    #[test]
    fn the_records_give_the_list_and_the_order_of_the_scheduler() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let mut scheduler = project(&root);

        let records = TaskList::from_records(&root).unwrap();
        assert_eq!(records.waiting, [7, 3, 9]);
        assert_eq!(
            records.tasks,
            [(3, MonitorInboxState::BlockedByDependency), (7, Queued)].into()
        );

        // The scheduler of the project, which read every Issue there is.
        let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&root);
        let issues = crate::scheduler_worker::load_cached_scheduler_candidates(&cache).unwrap();
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        crate::scheduler_worker::bind_scheduler_source_repository(&mut scheduler, &root);
        crate::scan_scheduler_candidates(&mut scheduler, &issues, &now);
        let gwtd = TaskList::shown_by(&scheduler.agent_status_at(&now));
        let report = records.compared_with_gwtd(&gwtd);
        assert!(report.agrees(), "{report}");

        std::fs::remove_dir_all(cache).unwrap();
        let report = TaskList::from_records(&root)
            .unwrap()
            .compared_with_gwtd(&gwtd);
        assert_eq!(report.unexplained.len(), 2, "{report}");
    }

    #[test]
    fn a_decided_difference_does_not_hide_another() {
        let gwtd = list(
            &[4, 5, 6],
            &[(4, BlockedByClaim), (8, LaunchFailed), (9, Launched)],
        );
        let records = list(
            &[4, 5, 6],
            &[(4, Queued), (5, Queued), (8, AgentFailed), (9, Launched)],
        );
        let report = records.compared_with_gwtd(&gwtd);
        assert!(report.agrees(), "{report}");
        assert!(report.to_string().contains("no record says it): 2"));
        assert!(report.to_string().contains("head of the queue): 1"));

        for other in [
            // The order, a state, and a task that only one side has.
            list(&[5, 4, 6], &[(4, Queued), (8, AgentFailed), (9, Launched)]),
            list(&[4, 5, 6], &[(4, Queued), (8, AgentFailed), (9, Queued)]),
            list(&[4, 5, 6], &[(4, Queued), (8, AgentFailed)]),
        ] {
            let report = other.compared_with_gwtd(&gwtd);
            assert_eq!(report.unexplained.len(), 1, "{report}");
            assert!(!report.to_string().contains('9'), "no number is shown");
        }
        let report = list(&[4], &[]).compared_with_gwtd(&list(&[4], &[(4, Queued)]));
        assert_eq!(report.unexplained.len(), 1, "the records miss a task");
    }
}
