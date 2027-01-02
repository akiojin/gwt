//! What a stuck task waits for (work-item-model-unification FR-015).
//!
//! Read from the state the row already has, so nothing is asked, stored or
//! started for it. A task whose agent failed is an error and not stuck, and one
//! that waits for its turn is queued ([`super::start_wait`]).

use super::*;
use gwt_core::stuck_reason::{StuckKind, StuckReason};

/// A stop that came without words is no question: whoever stopped the task
/// knows why, and only a put-back starts it again.
const STOPPED_BY_HAND: &str = "This task was stopped by hand. Put it back in the queue to go on.";

impl SchedulerInboxItem {
    pub(super) fn stuck_reason(&self) -> Option<StuckReason> {
        let told = |fallback: &str| {
            [&self.error_message, &self.exclusion_reason]
                .into_iter()
                .flatten()
                .map(|text| match text.strip_prefix(STOP_ONLY_REASON_PREFIX) {
                    Some(reason) if reason.trim().starts_with(STOPPED_WITHOUT_REASON) => {
                        STOPPED_BY_HAND
                    }
                    Some(reason) => reason,
                    None => text,
                })
                .map(str::trim)
                .find(|text| !text.is_empty())
                .unwrap_or(fallback)
                .to_string()
        };
        let (kind, reason) = match self.state {
            MonitorInboxState::BlockedByDependency => {
                let open = self
                    .dependency
                    .iter()
                    .flat_map(|status| &status.blocked_by)
                    .map(|blocker| format!("#{}", blocker.number))
                    .collect::<Vec<_>>();
                let reason = if open.is_empty() {
                    told("Another task has to finish first.")
                } else {
                    format!("Waits until {} is done.", open.join(", "))
                };
                (StuckKind::Dependency, reason)
            }
            MonitorInboxState::BlockedByClaim => (
                StuckKind::Conflict,
                match self.blocked_by_owner.as_deref().map(str::trim) {
                    Some(owner) if !owner.is_empty() => {
                        let computer = crate::process::claim_computer_name(owner);
                        format!("Another gwt works on this task: {computer}.")
                    }
                    _ => "Another gwt works on this task.".to_string(),
                },
            ),
            // Said first: nobody else can make these.
            MonitorInboxState::AwaitingMeasurement | MonitorInboxState::AwaitingVerification
                if crate::merged_checks::own_checks(self) > 0 =>
            {
                let reason = match crate::merged_checks::own_checks(self) {
                    1 => "The change is in. One thing is left for you to check.".to_string(),
                    count => format!("The change is in. {count} things are left for you to check."),
                };
                (StuckKind::Decision, reason)
            }
            MonitorInboxState::AwaitingMeasurement => (
                StuckKind::Information,
                told("The change is in. Its measured results are not there yet."),
            ),
            MonitorInboxState::AwaitingVerification => (
                StuckKind::Environment,
                told("The change is in. It is checked in a release or on another computer."),
            ),
            MonitorInboxState::NeedsHuman => (
                StuckKind::Decision,
                told("A person decides how this task goes on."),
            ),
            _ => return None,
        };
        Some(StuckReason::new(kind, reason))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stuck(change: impl FnOnce(&mut SchedulerInboxItem)) -> Option<StuckReason> {
        let mut item: SchedulerInboxItem = serde_json::from_value(serde_json::json!({
            "issue": {"number": 41, "title": "Task", "labels": [], "state": "open"},
            "state": "queued",
        }))
        .unwrap();
        change(&mut item);
        item.stuck_reason()
    }

    /// AC-017: every stuck row has one of the six kinds and words beside it.
    #[test]
    fn every_state_that_waits_names_its_kind_and_a_reason() {
        for (state, kind) in [
            (
                MonitorInboxState::BlockedByDependency,
                StuckKind::Dependency,
            ),
            (MonitorInboxState::BlockedByClaim, StuckKind::Conflict),
            (
                MonitorInboxState::AwaitingMeasurement,
                StuckKind::Information,
            ),
            (
                MonitorInboxState::AwaitingVerification,
                StuckKind::Environment,
            ),
            (MonitorInboxState::NeedsHuman, StuckKind::Decision),
        ] {
            let reason = stuck(|item| item.state = state).unwrap();
            assert_eq!(reason.kind, Some(kind), "{state:?}");
            assert!(!reason.reason.is_empty(), "{state:?}");
        }
        for state in [
            MonitorInboxState::Queued,
            MonitorInboxState::Launched,
            MonitorInboxState::LaunchFailed,
            MonitorInboxState::AgentFailed,
            MonitorInboxState::BundledWith,
            MonitorInboxState::Released,
        ] {
            assert_eq!(stuck(|item| item.state = state), None, "{state:?}");
        }
    }

    /// issue-completion-settlement FR-034: what only the person can check is
    /// not told as a wait for a tool.
    #[test]
    fn a_merged_task_with_own_checks_waits_for_the_person() {
        let body = "## Acceptance Criteria\n- [x] AC-1: builds\n- [ ] AC-2: (visual) looks right\n- [ ] AC-3: (owner) feels right\n- [ ] AC-4: (release-verification) installs\n";
        let reason = stuck(|item| {
            item.state = MonitorInboxState::AwaitingVerification;
            item.issue.body = Some(body.into());
        })
        .unwrap();
        assert_eq!(reason.kind, Some(StuckKind::Decision));
        assert_eq!(
            reason.reason,
            "The change is in. 2 things are left for you to check."
        );
        let reason = stuck(|item| {
            item.state = MonitorInboxState::AwaitingVerification;
            item.issue.body = Some(
                body.replace("(visual)", "(main-verification)")
                    .replace("(owner)", "(host-verification)"),
            );
        })
        .unwrap();
        assert_eq!(reason.kind, Some(StuckKind::Environment));
    }

    /// Both readers of the queue get it: the screen and `scheduler.status`.
    #[test]
    fn the_screen_and_the_status_carry_the_same_reason() {
        let mut monitor = SchedulerState::new(SchedulerConfig::default());
        let mut item: SchedulerInboxItem = serde_json::from_value(serde_json::json!({
            "issue": {"number": 41, "title": "Task", "labels": [], "state": "open"},
            "state": "awaiting_verification",
        }))
        .unwrap();
        monitor.inbox.push(item.clone());
        let now = "2026-12-26T00:00:00Z";
        let shown = monitor.inbox_view_at(now)[0].stuck.clone();
        assert_eq!(
            shown.as_ref().and_then(|stuck| stuck.kind),
            Some(StuckKind::Environment)
        );
        assert_eq!(monitor.agent_status_at(now).inbox[0].stuck, shown);
        assert_eq!(monitor.inbox[0].stuck, None, "it is never stored");

        // A row from a gwt without the field still reads.
        item.stuck = shown;
        let mut wire = serde_json::to_value(&item).unwrap();
        assert_eq!(wire["stuck"]["kind"], "environment");
        wire.as_object_mut().unwrap().remove("stuck");
        assert_eq!(
            serde_json::from_value::<SchedulerInboxItem>(wire)
                .unwrap()
                .stuck,
            None
        );
    }

    #[test]
    fn the_reason_names_what_is_known() {
        let words = |change: fn(&mut SchedulerInboxItem)| stuck(change).unwrap().reason;
        assert_eq!(
            words(|item| {
                item.state = MonitorInboxState::BlockedByDependency;
                item.dependency = Some(SchedulerDependencyStatus {
                    blocked_by: vec![
                        SchedulerDependencyBlocker { number: 7 },
                        SchedulerDependencyBlocker { number: 9 },
                    ],
                    cycle: false,
                    bundle_with: Vec::new(),
                    bundled_with: None,
                });
            }),
            "Waits until #7, #9 is done."
        );
        assert_eq!(
            words(|item| {
                item.state = MonitorInboxState::BlockedByClaim;
                item.blocked_by_owner = Some("mac-7".into());
            }),
            "Another gwt works on this task: mac-7."
        );
        // A marker says nothing to a person (FR-259).
        assert_eq!(
            words(|item| {
                item.state = MonitorInboxState::BlockedByClaim;
                item.blocked_by_owner = Some("pc-0123456789abcdef:gwt:7".into());
            }),
            "Another gwt works on this task: Computer cdef."
        );
        assert_eq!(
            words(|item| {
                item.state = MonitorInboxState::NeedsHuman;
                item.error_message = Some("stopped: wrong direction".into());
            }),
            "wrong direction"
        );
        assert_eq!(
            words(|item| {
                item.state = MonitorInboxState::NeedsHuman;
                item.error_message = Some("stopped: no reason given".into());
            }),
            STOPPED_BY_HAND
        );
    }
}
