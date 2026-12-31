//! What the pictures of the tasks need beside the state of each task
//! (task-site FR-018 to FR-021). While agents write, the list of tasks is
//! built every second and more, so it takes all of this from memory: the towns
//! are read on the worker that counts the waiting decisions, and the commits
//! come with the roster that a page asked for.

use gwt::protocol::{SideGateHold, SideReviewFailure, SideTaskRecord};
use gwt::work_results::town::{Town, TownLooks, Towns};
use gwt_core::repo_hash::ProjectKey;

use super::*;

#[derive(Debug, Default)]
pub(crate) struct TaskSites {
    pub(super) looks: Arc<TownLooks>,
    towns: HashMap<PathBuf, Arc<Town>>,
    /// The commits of each Session that the last roster of its project counted.
    commits: HashMap<ProjectKey, HashMap<String, usize>>,
}

impl TaskSites {
    pub(super) fn town_of(&self, project_root: &Path) -> Option<Arc<Town>> {
        self.towns.get(project_root).cloned()
    }

    pub(super) fn commits_of(&self, project: &ProjectKey, session_id: &str) -> Option<usize> {
        self.commits.get(project)?.get(session_id).copied()
    }
}

/// A task whose change is in.
pub(super) fn landed() -> SideTaskRecord {
    SideTaskRecord {
        phase: gwt::AutonomousPhase::Delivering,
        conditions: None,
        gate_hold: None,
        review_failure: None,
    }
}

/// The part of the scheduler's record that the pictures show.
pub(super) fn record_of(issue: &gwt::scheduler::AutonomousIssueSummary) -> SideTaskRecord {
    SideTaskRecord {
        phase: issue.phase,
        conditions: issue.conditions,
        // Not since when and for how many looks: those change on every look.
        gate_hold: issue.gate_hold.as_ref().map(|hold| SideGateHold {
            reason: hold.reason.clone(),
            failed_checks: hold
                .failed_checks
                .keys()
                .map(|name| (name.clone(), true))
                .collect(),
        }),
        review_failure: (issue.review_failure.as_ref()).map(|failure| SideReviewFailure {
            reviewed_sha: failure.reviewed_sha.clone(),
        }),
    }
}

impl AppRuntime {
    /// A worker found other towns. The answer is what the pages have to change.
    pub(crate) fn towns_read(&mut self, towns: Towns) -> Vec<OutboundEvent> {
        for (root, town) in towns {
            match town {
                Some(town) => self.task_sites.towns.insert(root, town),
                None => self.task_sites.towns.remove(&root),
            };
        }
        self.side_list_change().into_iter().collect()
    }

    /// Keeps the commits that a roster on its way to a page counted.
    pub(super) fn keep_commits(&mut self, context: &ProjectContext, event: &BackendEvent) {
        let BackendEvent::AgentRoster { roster, .. } = event else {
            return;
        };
        if roster.project_key != context.project_key.as_str() {
            return;
        }
        let counted = (roster.by_session.iter())
            .filter_map(|(session, facts)| Some((session.clone(), facts.ahead_of_base?)));
        self.task_sites
            .commits
            .insert(context.project_key.clone(), counted.collect());
    }

    /// No page shows the project, so nobody counts its commits any more, and an
    /// old count would stand for the work of today.
    pub(crate) fn forget_commits(&mut self, project_root: &Path) {
        if let Some(context) = self.project_context_for_root(project_root) {
            self.task_sites.commits.remove(&context.project_key);
        }
    }
}
