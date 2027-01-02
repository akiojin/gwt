//! A pull request that hides characters stays where it is until the user says
//! that it may merge (autonomous-execution-auto-merge FR-014).
use super::*;

impl SchedulerState {
    /// No review starts, and an auto-merge that the repository turned on by
    /// itself is called off. The agent hears once what to do.
    pub(crate) fn hold_hidden_characters(
        &mut self,
        issue_number: u64,
        pr_number: u64,
        head: &str,
        armed: bool,
        why: &str,
        now: &str,
    ) {
        if armed {
            ensure_auto_merge_disarm_effect(
                &mut self.pending_effects,
                self.effect_authority_epoch,
                &format!("hidden:{issue_number}:{pr_number}:{head}"),
                issue_number,
                pr_number,
            );
        }
        let reason = format!("PR #{pr_number} is not reviewed or merged: {why}");
        self.hold_review_for_the_agent(issue_number, reason, now);
    }

    /// The review waits for something that only the agent can do, and the
    /// agent hears about it once.
    pub(crate) fn hold_review_for_the_agent(
        &mut self,
        issue_number: u64,
        reason: String,
        now: &str,
    ) {
        let standing = self
            .autonomous_record(issue_number)
            .and_then(|record| record.review_dispatch_hold.as_ref())
            .filter(|hold| hold.reason == reason)
            .map(|hold| hold.since.clone());
        if standing.is_none() {
            self.request_autonomous_steering(issue_number, reason.clone(), now);
        }
        self.hold_review_dispatch(
            issue_number,
            AutonomousReviewDispatchHold {
                reason,
                since: standing.unwrap_or_else(|| now.to_string()),
                maker_waits: false,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-30T09:00:00Z";
    const LATER: &str = "2026-12-30T09:05:00Z";

    /// AC-023
    #[test]
    fn a_pull_request_that_hides_something_waits_with_its_merge_called_off() {
        let mut monitor =
            SchedulerState::with_prefs(SchedulerConfig::default(), SchedulerPrefs::default());
        monitor.set_autonomous_phase(42, AutonomousPhase::Implementing);
        let disarms = |monitor: &SchedulerState| {
            monitor
                .pending_effects
                .iter()
                .filter(|effect| {
                    matches!(
                        effect.payload,
                        SchedulerEffectPayload::DisarmAutoMerge { pr_number: 7, .. }
                    )
                })
                .count()
        };
        monitor.hold_hidden_characters(42, 7, "abc", false, "x.js hides 4", NOW);
        assert_eq!(disarms(&monitor), 0, "nothing would merge it");
        for now in [NOW, LATER] {
            monitor.hold_hidden_characters(42, 7, "abc", true, "x.js hides 4", now);
        }
        assert_eq!(disarms(&monitor), 1);
        let record = monitor.autonomous_record(42).unwrap();
        assert_eq!(record.phase, AutonomousPhase::Implementing);
        let hold = record.review_dispatch_hold.as_ref().unwrap();
        assert_eq!(hold.since, NOW);
        assert!(hold.reason.contains("x.js hides 4"), "{hold:?}");
        let steering = record.steering.as_ref().unwrap();
        assert_eq!((steering.count, &steering.reason), (1, &hold.reason));
    }
}
