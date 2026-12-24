//! Budgets of the paths that are not a [`super::PerfRoute`] (Issue #8104).
//!
//! SPEC #3820 lists every path a person waits on. Six of them run in the page,
//! in a worker or in another process, so they have no route of their own. Their
//! ceilings live here, with the value each one is judged by.

/// One path of the SPEC #3820 inventory and its p95 ceiling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathBudget {
    /// The path's ID in the inventory.
    pub id: &'static str,
    /// p95 ceiling in milliseconds.
    pub budget_ms: f64,
    pub measured_by: MeasuredBy,
    /// Ceiling of what one run may consume, when it consumes more than time.
    pub consumption: Option<Consumption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuredBy {
    /// Samples with this perf-log `target`; `*` stands for one name in it.
    /// `perf.summary` judges them.
    PerfLog(&'static str),
    /// Samples a browser driver takes; see `docs/perf/README.md`.
    BrowserDriver(&'static str),
}

/// What one run may consume at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consumption {
    /// Charged to the GitHub budget (SPEC #4093). An unchanged REST page is not
    /// charged. The machine-wide throttle still decides whether a run starts.
    GitHub {
        rest_requests: u32,
        graphql_points: u32,
    },
    /// Git processes started when no branch tip moved since the last run.
    GitProcessesWhenUnchanged(u32),
}

const TERMINAL_DRIVER: &str = "terminal-latency-inventory-live.spec.ts";
/// Operation name of one Issues scan in the perf log.
pub const ISSUE_SCAN_OPERATION: &str = "issue.monitor.scan";
/// Operation name of one full Issue cache refresh in the perf log.
pub const GITHUB_SYNC_OPERATION: &str = "github.issue_sync";
/// Phase that covers a whole run of the two operations above.
pub const TOTAL_PHASE: &str = "total";

pub const PATH_BUDGETS: [PathBudget; 6] = [
    // Prompt submitted to the next input reflected: one interaction.
    PathBudget {
        id: "P07",
        budget_ms: super::budget::DEFAULT_UI_RESPONSE_BUDGET_MS,
        measured_by: MeasuredBy::BrowserDriver(TERMINAL_DRIVER),
        consumption: None,
    },
    // One Issues scan. A person sees a queued Issue start only after it.
    PathBudget {
        id: "P10",
        budget_ms: 10_000.0,
        measured_by: MeasuredBy::PerfLog("phase:gwtd:issue.monitor.scan.total"),
        consumption: Some(Consumption::GitHub {
            rest_requests: 30,
            graphql_points: 10,
        }),
    },
    // An index rebuild request to the finished rebuild, its queue included.
    PathBudget {
        id: "P11",
        budget_ms: 1_800_000.0,
        measured_by: MeasuredBy::PerfLog("phase:gwtd:index.rebuild.*.total"),
        consumption: None,
    },
    // One full Issue cache refresh.
    PathBudget {
        id: "P12",
        budget_ms: 10_000.0,
        measured_by: MeasuredBy::PerfLog("phase:gwtd:github.issue_sync.total"),
        consumption: Some(Consumption::GitHub {
            rest_requests: 12,
            graphql_points: 0,
        }),
    },
    // PTY output arriving at the page to the frame that shows it: three frames
    // at 60 Hz.
    PathBudget {
        id: "P17",
        budget_ms: 50.0,
        measured_by: MeasuredBy::BrowserDriver(TERMINAL_DRIVER),
        consumption: None,
    },
    // One pass of the merge-status worker, off the GUI event loop.
    PathBudget {
        id: "P20",
        budget_ms: 2_000.0,
        measured_by: MeasuredBy::PerfLog("phase:work_events.ingest.merge_status"),
        consumption: Some(Consumption::GitProcessesWhenUnchanged(0)),
    },
];

/// Records the whole run of an operation when it ends. A failed run made a
/// person wait too, so it is recorded as well.
pub struct OperationTimer {
    operation: &'static str,
    started: std::time::Instant,
}

impl OperationTimer {
    pub fn start(operation: &'static str) -> Self {
        Self {
            operation,
            started: std::time::Instant::now(),
        }
    }
}

impl Drop for OperationTimer {
    fn drop(&mut self) {
        super::record_operation_phase(self.operation, TOTAL_PHASE, self.started.elapsed());
    }
}

/// The ceiling for samples with this perf-log `target`, if a path has one.
pub fn budget_for_target(target: &str) -> Option<f64> {
    PATH_BUDGETS
        .iter()
        .find(|path| match path.measured_by {
            MeasuredBy::PerfLog(pattern) => matches_target(pattern, target),
            MeasuredBy::BrowserDriver(_) => false,
        })
        .map(|path| path.budget_ms)
}

fn matches_target(pattern: &str, target: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == target,
        Some((before, after)) => target
            .strip_prefix(before)
            .and_then(|rest| rest.strip_suffix(after))
            .is_some_and(|name| !name.is_empty() && !name.contains('.')),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::{PerfBudgets, PerfRoute, WORK_MERGE_STATUS_PHASE};

    /// Issue #8104 AC-1: every path without a route has a positive ceiling and
    /// says which value it is judged by.
    #[test]
    fn the_six_paths_without_a_route_have_a_ceiling() {
        let ids: Vec<&str> = PATH_BUDGETS.iter().map(|path| path.id).collect();
        assert_eq!(ids, ["P07", "P10", "P11", "P12", "P17", "P20"]);
        for path in PATH_BUDGETS {
            assert!(path.budget_ms > 0.0, "{} has no ceiling", path.id);
            if let MeasuredBy::PerfLog(target) = path.measured_by {
                assert_eq!(PerfRoute::from_target(target), None, "{}", path.id);
            }
        }
    }

    /// Issue #8104 AC-2: the paths that call GitHub or Git limit that too.
    #[test]
    fn paths_that_call_github_or_git_limit_the_calls() {
        let consumption = |id: &str| {
            PATH_BUDGETS
                .iter()
                .find(|path| path.id == id)
                .and_then(|path| path.consumption)
        };
        assert!(matches!(
            consumption("P10"),
            Some(Consumption::GitHub { .. })
        ));
        assert!(matches!(
            consumption("P12"),
            Some(Consumption::GitHub {
                graphql_points: 0,
                ..
            })
        ));
        assert_eq!(
            consumption("P20"),
            Some(Consumption::GitProcessesWhenUnchanged(0))
        );
    }

    #[test]
    fn recorded_samples_find_their_ceiling() {
        let budgets = PerfBudgets::default();
        for (target, expected) in [
            (
                PerfRoute::WorkEventsIngest.phase_target(WORK_MERGE_STATUS_PHASE),
                Some(2_000.0),
            ),
            (
                super::super::global::operation_phase_target(ISSUE_SCAN_OPERATION, TOTAL_PHASE),
                Some(10_000.0),
            ),
            (
                super::super::global::operation_phase_target(GITHUB_SYNC_OPERATION, TOTAL_PHASE),
                Some(10_000.0),
            ),
            (
                "phase:gwtd:index.rebuild.issues.total".into(),
                Some(1_800_000.0),
            ),
            ("phase:gwtd:index.rebuild.issues.heavy_wait".into(), None),
            ("phase:work_events.ingest.read".into(), None),
        ] {
            assert_eq!(
                super::super::summary::budget_for_target(&target, None, &budgets),
                expected,
                "{target}"
            );
        }
    }
}
