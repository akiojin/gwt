//! How long gwt waits for a pull request to merge, and how often it lets the
//! agent correct one by itself (issue-monitor-autonomous-mode FR-019, FR-024
//! and FR-030). The user sets both for a project.
use super::*;

/// The merge wait a person can set: five minutes to a week.
const MERGE_WAIT_MINUTES: std::ops::RangeInclusive<u64> = 5..=7 * 24 * 60;
/// No automatic correction, up to twenty.
const FIX_ROUNDS: std::ops::RangeInclusive<u32> = 0..=20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryLimits {
    /// A pull request that has not merged after this long is given back.
    pub merge_wait_minutes: u64,
    /// Corrections of one pull request before the PM or a person decides. Zero
    /// means that gwt corrects none by itself.
    pub fix_rounds: u32,
}

impl DeliveryLimits {
    fn of(tuning: &AutonomousTuning) -> Self {
        Self {
            merge_wait_minutes: tuning.merge_watch_timeout_secs.div_ceil(60),
            fix_rounds: tuning.deliver_fix_loop_cap,
        }
    }
}

impl Default for DeliveryLimits {
    fn default() -> Self {
        Self::of(&AutonomousTuning::default())
    }
}

/// The limits of a project beside the ones gwt starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryLimitsView {
    #[serde(flatten)]
    pub limits: DeliveryLimits,
    pub defaults: DeliveryLimits,
}

/// What a person changes. A limit left out stays as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryLimitsChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_wait_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_rounds: Option<u32>,
}

impl DeliveryLimitsChange {
    /// Refuse a change that sets nothing or leaves the allowed range.
    pub fn check(&self) -> Result<(), String> {
        if *self == Self::default() {
            return Err("Nothing to change.".into());
        }
        if self
            .merge_wait_minutes
            .is_some_and(|minutes| !MERGE_WAIT_MINUTES.contains(&minutes))
        {
            return Err("The wait for a merge can be 5 minutes to 7 days.".into());
        }
        if self
            .fix_rounds
            .is_some_and(|rounds| !FIX_ROUNDS.contains(&rounds))
        {
            return Err("A pull request can be corrected up to 20 times.".into());
        }
        Ok(())
    }
}

impl DeliveryLimitsView {
    pub(crate) fn of(tuning: &AutonomousTuning) -> Self {
        Self {
            limits: DeliveryLimits::of(tuning),
            defaults: DeliveryLimits::default(),
        }
    }
}

impl SchedulerState {
    pub fn delivery_limits(&self) -> DeliveryLimitsView {
        DeliveryLimitsView::of(&self.autonomous_tuning)
    }

    /// Pull requests that already wait follow the new limits from the next
    /// scan on: the time they have waited and the corrections they had count.
    pub fn set_delivery_limits(&mut self, change: DeliveryLimitsChange) -> Result<(), String> {
        change.check()?;
        if let Some(minutes) = change.merge_wait_minutes {
            self.autonomous_tuning.merge_watch_timeout_secs = minutes * 60;
        }
        if let Some(rounds) = change.fix_rounds {
            self.autonomous_tuning.deliver_fix_loop_cap = rounds;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(minutes: Option<u64>, rounds: Option<u32>) -> DeliveryLimitsChange {
        DeliveryLimitsChange {
            merge_wait_minutes: minutes,
            fix_rounds: rounds,
        }
    }

    #[test]
    fn the_limits_start_at_an_hour_and_five_corrections_and_stay_until_changed() {
        let mut monitor = SchedulerState::new(SchedulerConfig::default());
        let first = DeliveryLimits {
            merge_wait_minutes: 60,
            fix_rounds: 5,
        };
        assert_eq!(monitor.delivery_limits().limits, first);
        assert_eq!(monitor.delivery_limits().defaults, first);

        monitor
            .set_delivery_limits(change(Some(180), None))
            .unwrap();
        assert_eq!(monitor.delivery_limits().limits.fix_rounds, 5);
        monitor.set_delivery_limits(change(None, Some(0))).unwrap();
        let view = monitor.status_view().delivery_limits.unwrap();
        assert_eq!(
            serde_json::to_value(view).unwrap(),
            serde_json::json!({
                "merge_wait_minutes": 180, "fix_rounds": 0,
                "defaults": {"merge_wait_minutes": 60, "fix_rounds": 5},
            })
        );

        // Both survive a restart.
        let again = SchedulerState::with_prefs(SchedulerConfig::default(), monitor.prefs());
        assert_eq!(again.delivery_limits(), monitor.delivery_limits());
    }

    #[test]
    fn a_limit_outside_its_range_changes_nothing() {
        let mut monitor = SchedulerState::new(SchedulerConfig::default());
        let before = monitor.prefs();
        for refused in [
            change(None, None),
            change(Some(4), Some(3)),
            change(Some(7 * 24 * 60 + 1), None),
            change(None, Some(21)),
        ] {
            assert!(monitor.set_delivery_limits(refused).is_err(), "{refused:?}");
        }
        assert_eq!(monitor.prefs(), before);
    }

    #[test]
    fn a_pull_request_that_already_waits_follows_the_new_time() {
        let mut monitor = SchedulerState::new(SchedulerConfig::default());
        monitor.set_autonomous_phase(42, AutonomousPhase::Delivering);
        assert!(!monitor.merge_watch_expired(42, "2026-12-26T00:00:00Z"));
        monitor
            .set_delivery_limits(change(Some(120), None))
            .unwrap();
        assert!(!monitor.merge_watch_expired(42, "2026-12-26T01:30:00Z"));
        monitor.set_delivery_limits(change(Some(30), None)).unwrap();
        assert!(monitor.merge_watch_expired(42, "2026-12-26T01:30:00Z"));
    }
}
