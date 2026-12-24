//! Protects the machine when it is about to run out of memory
//! (issue-monitor-autonomous-mode FR-091, scheduler FR-041).
//!
//! A lower limit only keeps new work from starting. Memory that is about to
//! run out takes everything down, so then, and only then, running work stops
//! too: one launch of the queue at a time, the newest first, until the danger
//! is over. The stopped Issue returns to the queue and goes on where it
//! stopped. The PM, reviews and agents a person started keep running.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use crate::IssueMonitorStopTarget;

/// Danger samples in a row before anything stops, so that a short peak does not.
const SAMPLES: u32 = 2;
/// Time for the memory of a stopped launch to come back before the next one.
const STOP_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub struct MachineMemoryGuard {
    last_sample: Option<u64>,
    critical_samples: u32,
    last_stop: Option<Instant>,
}

impl MachineMemoryGuard {
    /// Called after each machine sample, for the projects this host has open.
    pub fn tick(&mut self, project_roots: &[PathBuf]) {
        if !self.observe(crate::agent_capacity::machine_memory_sample())
            || self
                .last_stop
                .is_some_and(|stopped| stopped.elapsed() < STOP_INTERVAL)
        {
            return;
        }
        for (root, target) in newest_launches(project_roots) {
            match crate::cli::issue::suspend_launch_for_memory(&root, &target) {
                Ok(true) => {
                    tracing::warn!(
                        issue = target.issue_number,
                        "stopped a running Issue because this machine is running out of memory"
                    );
                    self.last_stop = Some(Instant::now());
                    return;
                }
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    issue = target.issue_number,
                    %error,
                    "a running Issue could not be stopped to free memory"
                ),
            }
        }
    }

    /// Whether the danger has lasted. A repeated sample counts once, and one
    /// without danger, or none at all, starts over.
    fn observe(&mut self, sample: Option<(u64, bool)>) -> bool {
        match sample {
            Some((observed_at, true)) => {
                if self.last_sample != Some(observed_at) {
                    self.last_sample = Some(observed_at);
                    self.critical_samples = self.critical_samples.saturating_add(1);
                }
            }
            _ => self.critical_samples = 0,
        }
        self.critical_samples >= SAMPLES
    }
}

/// Every running launch of the queues of these projects, the newest first.
pub(crate) fn newest_launches(project_roots: &[PathBuf]) -> Vec<(PathBuf, IssueMonitorStopTarget)> {
    let mut launches = Vec::new();
    for root in project_roots {
        let prefs = match crate::load_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(root),
        ) {
            Ok(prefs) => prefs,
            Err(error) => {
                tracing::warn!(%error, "Issues of a project are unreadable, so none of them stops");
                continue;
            }
        };
        let monitor =
            crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        launches.extend(
            monitor
                .running_launches()
                .into_iter()
                .map(|(started, target)| (started, root.clone(), target)),
        );
    }
    launches.sort_by(|left, right| right.0.cmp(&left.0));
    launches
        .into_iter()
        .map(|(_, root, target)| (root, target))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lasting_danger_stops_work() {
        let mut guard = MachineMemoryGuard::default();
        assert!(!guard.observe(Some((10, true))));
        assert!(!guard.observe(Some((10, true))), "the same sample again");
        assert!(guard.observe(Some((20, true))));
        assert!(!guard.observe(Some((30, false))));
        assert!(!guard.observe(Some((40, true))));
        assert!(!guard.observe(None), "nothing measured is not a danger");
        assert!(!guard.observe(Some((50, true))));
    }
}
