//! Agents that outlived the previous gwt come back by themselves with the
//! owner's first inventory (Issue #9051, SPEC core/seat-host FR-034).
//! Until then an automatic restore, or an automatic PM start, would compete
//! with an agent that is still running.

use super::{AppRuntime, OutboundEvent, ProjectContext};
use std::time::{Duration, Instant};

/// An owner that has not answered by then is not going to bring them back.
const SEAT_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub(crate) enum SeatWait {
    #[default]
    NotAsked,
    Waiting {
        until: Instant,
        start_pm: bool,
    },
    Over,
}

impl AppRuntime {
    /// Whether this project may still get running agents back. The question
    /// is asked once: agents of this process are never waited for.
    pub(super) fn waits_for_running_seats(&mut self, context: &ProjectContext) -> bool {
        let project_key = context.project_key.to_string();
        let Some(state) = self.project_state_mut(context) else {
            return false;
        };
        match state.seat_wait {
            SeatWait::Waiting { .. } => return true,
            SeatWait::Over => return false,
            SeatWait::NotAsked => {}
        }
        if !gwt::seat_host::project_has_seats(&project_key) {
            state.seat_wait = SeatWait::Over;
            return false;
        }
        let until = Instant::now() + SEAT_WAIT;
        state.seat_wait = SeatWait::Waiting {
            until,
            start_pm: false,
        };
        self.ask_for_running_seats(context);
        #[cfg(not(test))]
        let super::BlockingTaskSpawner::Tokio(handle, _) = &self.blocking_tasks;
        #[cfg(test)]
        let super::BlockingTaskSpawner::Tokio(handle, _) = &self.blocking_tasks
        else {
            return true;
        };
        let proxy = self.proxy.clone();
        handle.spawn(async move {
            tokio::time::sleep_until(until.into()).await;
            proxy.send(crate::UserEvent::GuiSliceContinue);
        });
        true
    }

    /// Ask the owner for its agents, and start the owner if it is gone. Nothing
    /// else starts it while the restores wait.
    pub(super) fn ask_for_running_seats(&self, context: &ProjectContext) {
        let _ = self.queue_owner_inventory(context, None, None, None);
    }

    /// Start the PM of a waiting project after the wait. False when the
    /// project does not wait.
    pub(super) fn start_pm_after_seat_wait(&mut self, tab_id: &str) -> bool {
        let Some(context) = self.project_context(tab_id) else {
            return false;
        };
        if !self.waits_for_running_seats(&context) {
            return false;
        }
        if let Some(state) = self.project_state_mut(&context) {
            if let SeatWait::Waiting { start_pm, .. } = &mut state.seat_wait {
                *start_pm = true;
            }
        }
        true
    }

    /// The owner has shown every agent it runs.
    pub(super) fn running_seats_are_known(
        &mut self,
        context: &ProjectContext,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state_mut(context) else {
            return Vec::new();
        };
        let SeatWait::Waiting { start_pm, .. } =
            std::mem::replace(&mut state.seat_wait, SeatWait::Over)
        else {
            return Vec::new();
        };
        if start_pm && !self.pending_startup_pm_tabs.contains(&context.tab_id) {
            self.pending_startup_pm_tabs.push(context.tab_id.clone());
        }
        self.startup_auto_resume_ready_events()
    }

    pub(super) fn end_expired_seat_waits(&mut self, now: Instant) -> Vec<OutboundEvent> {
        let expired: Vec<_> = self
            .project_states
            .values()
            .filter(
                |state| matches!(state.seat_wait, SeatWait::Waiting { until, .. } if now >= until),
            )
            .map(|state| state.context.clone())
            .collect();
        expired
            .into_iter()
            .flat_map(|context| {
                tracing::warn!(
                    project_key = %context.project_key,
                    "the owner did not show its running agents in time; restoring without them"
                );
                self.running_seats_are_known(&context)
            })
            .collect()
    }
}
