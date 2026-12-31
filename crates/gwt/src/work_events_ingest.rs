//! Runtime scheduling for the shared project Work event intake engine.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::app_runtime::ProjectContext;

#[cfg(test)]
use gwt::project_work_events::ingest_project_work_events_paths_with_inventory;

// Preserve the binary runtime tests' paths-injected entry point across the
// library extraction; Cargo does not enable cfg(test) on library dependencies.
#[cfg(test)]
pub(crate) fn ingest_project_work_events_paths(
    project_root: &std::path::Path,
    work_items_path: &std::path::Path,
    state_path: &std::path::Path,
) -> gwt::project_work_events::WorkEventsIngestSummary {
    ingest_project_work_events_paths_with_inventory(project_root, work_items_path, state_path, None)
}

/// How long a project is left alone after a round that took `took`, unless a
/// person opens it: a computer with hundreds of worktrees must not do little
/// else than look at them.
fn rest_after(took: Duration) -> Duration {
    (took * 10).min(Duration::from_secs(600))
}

/// One worker and one coalesced follow-up per project, including forced opens.
#[derive(Default)]
pub(crate) struct WorkEventsIngestQueue {
    /// Until when each project is left alone.
    rests: Mutex<HashMap<gwt_core::repo_hash::ProjectKey, Instant>>,
    pending: Mutex<HashMap<gwt_core::repo_hash::ProjectKey, Option<ProjectContext>>>,
}

pub(crate) struct WorkEventsIngestWorker {
    queue: Arc<WorkEventsIngestQueue>,
    project: gwt_core::repo_hash::ProjectKey,
    active: bool,
    /// When the round that runs began.
    began: Instant,
}

impl WorkEventsIngestQueue {
    pub(crate) fn request(
        self: &Arc<Self>,
        context: ProjectContext,
    ) -> Option<WorkEventsIngestWorker> {
        let project = context.project_key.clone();
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(requested) = pending.get_mut(&project) {
            *requested = Some(context);
            return None;
        }
        pending.insert(project.clone(), None);
        Some(WorkEventsIngestWorker {
            queue: Arc::clone(self),
            project,
            active: true,
            began: Instant::now(),
        })
    }

    /// Whether a worker is on the project, or was until just now.
    pub(crate) fn rests(&self, project: &gwt_core::repo_hash::ProjectKey) -> bool {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.contains_key(project) {
            return true;
        }
        self.rests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(project)
            .is_some_and(|until| Instant::now() < *until)
    }
}

impl WorkEventsIngestWorker {
    /// The project to go on with after a pass that stopped at its limit: a
    /// newer context if one was requested meanwhile. That request asked for
    /// more than the rest, so it stays for a round of its own.
    pub(crate) fn go_on(&self, unfinished: ProjectContext) -> ProjectContext {
        self.queue
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&self.project)
            .cloned()
            .flatten()
            .unwrap_or(unfinished)
    }

    pub(crate) fn finish_pass(&mut self) -> Option<ProjectContext> {
        // Counted from here: the round itself was no rest.
        let now = Instant::now();
        self.queue
            .rests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                self.project.clone(),
                now + rest_after(now.duration_since(self.began)),
            );
        self.began = now;
        let mut pending = self
            .queue
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(context) = pending.get_mut(&self.project).and_then(Option::take) {
            Some(context)
        } else {
            pending.remove(&self.project);
            self.active = false;
            None
        }
    }
}

impl Drop for WorkEventsIngestWorker {
    fn drop(&mut self) {
        if self.active {
            self.queue
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.project);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// FR-005d: the pause is counted from the end of a round, however long it
    /// took, and nothing but an open project's request comes in between.
    #[test]
    fn a_project_rests_after_a_round_for_ten_times_as_long() {
        assert_eq!(rest_after(Duration::from_secs(2)), Duration::from_secs(20));
        assert_eq!(
            rest_after(Duration::from_secs(840)),
            Duration::from_secs(600)
        );

        let queue = Arc::new(WorkEventsIngestQueue::default());
        let project = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
        let other = gwt_core::repo_hash::ProjectKey::parse("fedcba9876543210").unwrap();
        let context = crate::app_runtime::ProjectContext {
            tab_id: "tab".into(),
            project_key: project.clone(),
            generation: 0,
            project_root: PathBuf::from("root"),
        };
        assert!(!queue.rests(&project));
        let mut worker = queue.request(context.clone()).unwrap();
        assert!(queue.rests(&project), "while the round runs");
        assert!(!queue.rests(&other));
        worker.began -= Duration::from_secs(840);
        assert!(worker.finish_pass().is_none());
        assert!(queue.rests(&project), "right after a round of 14 minutes");
        assert!(queue.request(context).is_some(), "an open is not held back");
    }

    #[test]
    fn project_ingest_coalesces_bursts_and_releases_failed_workers() {
        let queue = Arc::new(WorkEventsIngestQueue::default());
        let project = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
        let other = gwt_core::repo_hash::ProjectKey::parse("fedcba9876543210").unwrap();
        let context = |project: &gwt_core::repo_hash::ProjectKey, generation| {
            crate::app_runtime::ProjectContext {
                tab_id: format!("tab-{generation}"),
                project_key: project.clone(),
                generation,
                project_root: PathBuf::from(format!("root-{generation}")),
            }
        };
        let mut worker = queue.request(context(&project, 0)).expect("first worker");
        for generation in 1..=100 {
            assert!(queue.request(context(&project, generation)).is_none());
        }
        let independent = queue
            .request(context(&other, 0))
            .expect("independent project");
        assert_eq!(
            worker.finish_pass(),
            Some(context(&project, 100)),
            "one follow-up preserves the latest reopened tab, root and generation"
        );
        assert_eq!(
            worker.go_on(context(&project, 100)),
            context(&project, 100),
            "an unfinished pass goes on"
        );
        assert!(queue.request(context(&project, 101)).is_none());
        for _ in 0..2 {
            assert_eq!(
                worker.go_on(context(&project, 100)),
                context(&project, 101),
                "for the newest context"
            );
        }
        assert_eq!(
            worker.finish_pass(),
            Some(context(&project, 101)),
            "and the request still gets a round of its own"
        );
        assert!(
            worker.finish_pass().is_none(),
            "the burst never becomes 100 workers"
        );
        let replacement = queue
            .request(context(&project, 101))
            .expect("completed admission");
        drop(worker);
        assert!(
            queue.request(context(&project, 102)).is_none(),
            "old guard cannot release replacement"
        );
        drop(replacement);
        let failed = queue
            .request(context(&project, 103))
            .expect("new admission");
        drop(failed);
        assert!(
            queue.request(context(&project, 104)).is_some(),
            "failure releases admission"
        );
        drop(independent);
    }
}
