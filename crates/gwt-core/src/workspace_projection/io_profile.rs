//! Phase attribution for Work projection I/O (Issue #8111 AC-1).
//!
//! The projection is read, rewritten and fenced by `works.lock` inside routes
//! that are measured elsewhere (startup, `workspace.update`, Work event
//! intake). Those callers live in the `gwt` crate and own the perf log; this
//! module only accumulates, per thread, how long the projection kept them.
//!
//! Collection is opt-in: without a [`ProjectionIoProfileScope`] on the current
//! thread every span is inert and reads no clock. Spans are exclusive — only
//! the outermost open span is charged — so a save that re-reads `works.json`
//! is one `Save`, and the phase totals never add up to more than the wall
//! time they were collected in.

use std::{
    cell::RefCell,
    marker::PhantomData,
    time::{Duration, Instant},
};

/// One attributable step of Work projection I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectionIoPhase {
    /// Waiting to acquire `works.lock`.
    LockWait,
    /// Reading and decoding `works.json`.
    Load,
    /// Publishing `works.json` together with its close proofs.
    Save,
    /// Writing the pending-transaction markers.
    Marker,
    /// Reading the machine-local close stream.
    CloseStreamLoad,
}

impl ProjectionIoPhase {
    /// Every phase, in reporting order.
    pub const ALL: [Self; 5] = [
        Self::LockWait,
        Self::Load,
        Self::Save,
        Self::Marker,
        Self::CloseStreamLoad,
    ];

    /// The perf-log phase name.
    pub fn name(self) -> &'static str {
        match self {
            Self::LockWait => "projection_lock_wait",
            Self::Load => "projection_load",
            Self::Save => "projection_save",
            Self::Marker => "projection_marker",
            Self::CloseStreamLoad => "projection_close_stream_load",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// How often one phase ran and how long it took in total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectionIoPhaseTotal {
    pub count: u32,
    pub elapsed: Duration,
}

/// The phase totals one scope observed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectionIoTotals([ProjectionIoPhaseTotal; ProjectionIoPhase::ALL.len()]);

impl ProjectionIoTotals {
    /// The total for one phase.
    pub fn get(&self, phase: ProjectionIoPhase) -> ProjectionIoPhaseTotal {
        self.0[phase.index()]
    }

    /// The phases that ran at least once, in reporting order.
    pub fn recorded(
        &self,
    ) -> impl Iterator<Item = (ProjectionIoPhase, ProjectionIoPhaseTotal)> + '_ {
        ProjectionIoPhase::ALL
            .into_iter()
            .map(|phase| (phase, self.get(phase)))
            .filter(|(_, total)| total.count > 0)
    }

    fn add(&mut self, phase: ProjectionIoPhase, elapsed: Duration) {
        let total = &mut self.0[phase.index()];
        total.count = total.count.saturating_add(1);
        total.elapsed = total.elapsed.saturating_add(elapsed);
    }

    fn since(&self, baseline: &Self) -> Self {
        let mut delta = Self::default();
        for phase in ProjectionIoPhase::ALL {
            let (now, before) = (self.get(phase), baseline.get(phase));
            delta.0[phase.index()] = ProjectionIoPhaseTotal {
                count: now.count.saturating_sub(before.count),
                elapsed: now.elapsed.saturating_sub(before.elapsed),
            };
        }
        delta
    }
}

#[derive(Default)]
struct State {
    scopes: u32,
    open_spans: u32,
    totals: ProjectionIoTotals,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Collects the projection I/O of the current thread until it is finished.
///
/// Scopes nest: each one reports what happened between its own start and
/// finish, so an enclosing scope also sees the work of the scopes inside it.
pub struct ProjectionIoProfileScope {
    baseline: ProjectionIoTotals,
    _thread_bound: PhantomData<*const ()>,
}

impl ProjectionIoProfileScope {
    /// Start collecting on the current thread.
    pub fn start() -> Self {
        let baseline = STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state.scopes == 0 {
                state.totals = ProjectionIoTotals::default();
            }
            state.scopes += 1;
            state.totals
        });
        Self {
            baseline,
            _thread_bound: PhantomData,
        }
    }

    /// Stop collecting and return what this scope observed.
    pub fn finish(self) -> ProjectionIoTotals {
        STATE.with(|state| state.borrow().totals.since(&self.baseline))
    }
}

impl Drop for ProjectionIoProfileScope {
    fn drop(&mut self) {
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.scopes = state.scopes.saturating_sub(1);
        });
    }
}

/// Charges the time until it is dropped to `phase`, unless another span is
/// already open on this thread or nothing is collecting.
pub(crate) struct ProjectionIoSpan {
    phase: ProjectionIoPhase,
    started: Option<Instant>,
    counted: bool,
}

pub(crate) fn span(phase: ProjectionIoPhase) -> ProjectionIoSpan {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.scopes == 0 {
            return ProjectionIoSpan {
                phase,
                started: None,
                counted: false,
            };
        }
        let outermost = state.open_spans == 0;
        state.open_spans += 1;
        ProjectionIoSpan {
            phase,
            started: outermost.then(Instant::now),
            counted: true,
        }
    })
}

impl Drop for ProjectionIoSpan {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.open_spans = state.open_spans.saturating_sub(1);
            if let Some(started) = self.started {
                state.totals.add(self.phase, started.elapsed());
            }
        });
    }
}

/// Charge an already measured duration to `phase`.
pub(crate) fn add(phase: ProjectionIoPhase, elapsed: Duration) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.scopes > 0 && state.open_spans == 0 {
            state.totals.add(phase, elapsed);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_outside_a_scope_are_not_collected() {
        drop(span(ProjectionIoPhase::Load));
        add(ProjectionIoPhase::LockWait, Duration::from_secs(1));

        let totals = ProjectionIoProfileScope::start().finish();

        assert_eq!(totals, ProjectionIoTotals::default());
        assert_eq!(totals.recorded().count(), 0);
    }

    #[test]
    fn only_the_outermost_span_is_charged() {
        let scope = ProjectionIoProfileScope::start();
        {
            let _save = span(ProjectionIoPhase::Save);
            drop(span(ProjectionIoPhase::Load));
            add(ProjectionIoPhase::LockWait, Duration::from_secs(1));
        }
        drop(span(ProjectionIoPhase::Load));
        add(ProjectionIoPhase::LockWait, Duration::from_secs(2));
        let totals = scope.finish();

        assert_eq!(totals.get(ProjectionIoPhase::Save).count, 1);
        assert_eq!(totals.get(ProjectionIoPhase::Load).count, 1);
        assert_eq!(
            totals.get(ProjectionIoPhase::LockWait),
            ProjectionIoPhaseTotal {
                count: 1,
                elapsed: Duration::from_secs(2),
            }
        );
        assert_eq!(
            totals
                .recorded()
                .map(|(phase, _)| phase.name())
                .collect::<Vec<_>>(),
            ["projection_lock_wait", "projection_load", "projection_save"]
        );
    }

    #[test]
    fn nested_scopes_each_report_their_own_interval() {
        let outer = ProjectionIoProfileScope::start();
        add(ProjectionIoPhase::Marker, Duration::from_secs(1));
        let inner = ProjectionIoProfileScope::start();
        add(ProjectionIoPhase::Marker, Duration::from_secs(2));
        let inner = inner.finish();
        let outer = outer.finish();

        assert_eq!(
            inner.get(ProjectionIoPhase::Marker),
            ProjectionIoPhaseTotal {
                count: 1,
                elapsed: Duration::from_secs(2),
            }
        );
        assert_eq!(
            outer.get(ProjectionIoPhase::Marker),
            ProjectionIoPhaseTotal {
                count: 2,
                elapsed: Duration::from_secs(3),
            }
        );
        // A finished scope leaves nothing behind for the next one.
        assert_eq!(
            ProjectionIoProfileScope::start().finish(),
            ProjectionIoTotals::default()
        );
    }

    #[test]
    fn another_thread_is_not_observed() {
        let scope = ProjectionIoProfileScope::start();
        std::thread::spawn(|| add(ProjectionIoPhase::Save, Duration::from_secs(1)))
            .join()
            .expect("worker thread");

        assert_eq!(scope.finish(), ProjectionIoTotals::default());
    }
}
