//! The pull request an Issue's review is about, when the owner recorded it
//! (issue-monitor-autonomous-mode FR-181).
use super::*;

impl AutonomousIssueRecord {
    /// The work is done and its review waits. An Issue that only has a pull
    /// request nobody recorded is still the agent's to finish, so a silent
    /// agent counts as stalled there.
    pub(super) fn is_held_for_review(&self) -> bool {
        self.review_dispatch_hold
            .as_ref()
            .is_some_and(|hold| !hold.reason.starts_with(crate::scheduler_review_target::HELD))
    }
}

impl SchedulerState {
    /// The branch whose pull request needs no record.
    pub(crate) fn work_branch(&self, issue_number: u64) -> String {
        self.inbox_item(issue_number)
            .and_then(|item| item.launch_plan.as_ref())
            .map_or_else(
                || format!("work/issue-{issue_number}"),
                |plan| plan.branch_name.clone(),
            )
    }

    /// The owner delivers through another pull request now. What a review said
    /// about the earlier one is not carried over, and the next scan reviews
    /// the new one from the start.
    pub(crate) fn forget_replaced_review(&mut self, issue_number: u64) {
        self.close_review_window(issue_number, SchedulerIdleKind::BindingDead);
        let record = self.autonomous_record_mut(issue_number);
        record.phase = AutonomousPhase::Implementing;
        record.pr_number = None;
        record.reviewed_sha = None;
        record.review_passed = None;
        record.review_basis = None;
        record.review_stands = false;
        record.review_attempts = None;
        record.review_dispatch_hold = None;
        record.gate_hold = None;
        record.delivering_since = None;
        record.deliver_fix_loops = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FR-181 (3): nothing of the closed pull request's review is left.
    #[test]
    fn the_review_of_a_replaced_pull_request_is_forgotten() {
        let mut monitor =
            SchedulerState::with_prefs(SchedulerConfig::default(), SchedulerPrefs::default());
        for passed in [false, true] {
            monitor.begin_review(42, 7, "abc123");
            monitor.record_review_verdict(42, passed);
            if passed {
                monitor.begin_delivering(42);
            } else {
                assert!(monitor
                    .review_retry_hold_reason(42, 9, Some("abc123"), "2027-01-02T00:00:00Z")
                    .is_some());
            }
            monitor.forget_replaced_review(42);
            let record = monitor.autonomous_record(42).unwrap();
            assert_eq!(record.phase, AutonomousPhase::Implementing);
            assert_eq!(
                (record.pr_number, &record.reviewed_sha, record.review_passed),
                (None, &None, None)
            );
            assert!(record.review_attempts.is_none());
            assert!(record.gate_remediation_reason().is_none());
            assert!(monitor
                .review_retry_hold_reason(42, 9, Some("abc123"), "2027-01-02T00:00:00Z")
                .is_none());
        }
    }
    /// A silent agent whose pull request nobody recorded is stalled, and one
    /// whose review waits for a place is not.
    #[test]
    fn only_a_settled_pull_request_counts_as_finished_work() {
        let mut monitor =
            SchedulerState::with_prefs(SchedulerConfig::default(), SchedulerPrefs::default());
        let mut is_held = |reason: &str| {
            monitor.hold_review_for_the_agent(42, reason.to_string(), "2027-01-02T00:00:00Z");
            monitor.autonomous_record(42).unwrap().is_held_for_review()
        };
        assert!(!is_held(&format!("{} (no record)", crate::scheduler_review_target::HELD)));
        assert!(is_held("max_active reached (1/1)"));
    }
}
