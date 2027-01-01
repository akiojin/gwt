//! What the independent reviews of a task said so far: how many of its
//! conditions the last one confirmed, and how often one sent the task back
//! (task-site FR-018). It goes with the record, which a landing ends.

use serde::{Deserialize, Serialize};

use super::AutonomousIssueRecord;
use crate::scheduler_gate::AcceptanceSnapshot;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewTally {
    /// The criteria the last review confirmed. Unset before the first one, and
    /// when it could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmed: Option<Vec<String>>,
    /// Two reviews of one commit send it back once.
    #[serde(default)]
    sent_back: u32,
}

impl ReviewTally {
    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// How many conditions of a task a review confirmed, of how many it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConditionsMet {
    pub met: usize,
    pub total: usize,
}

impl AutonomousIssueRecord {
    /// A verdict on `reviewed_sha` arrived. Called before the record takes it.
    /// A review of one slice of a specification judges none of the conditions.
    pub(super) fn count_review(&mut self, passed: bool, confirmed: Option<Vec<String>>) {
        let again = self.review_attempts.as_ref().is_some_and(|last| {
            last.verdict_failed && self.reviewed_sha.as_ref() == Some(&last.reviewed_sha)
        });
        self.review_tally.sent_back += u32::from(!passed && !again);
        self.review_tally.confirmed = confirmed;
    }

    /// Whether a review of `required` judges the conditions of the task.
    pub(super) fn judges_conditions(&self, required: &[String]) -> bool {
        let snapshot = self.acceptance_snapshot.as_ref();
        snapshot.is_some_and(|snapshot| required.iter().any(|id| snapshot.ids.contains(id)))
    }

    /// Other conditions than the ones that the last review read.
    pub(super) fn forget_confirmed_unless(&mut self, snapshot: &AcceptanceSnapshot) {
        if self.acceptance_snapshot.as_ref() != Some(snapshot) {
            self.review_tally.confirmed = None;
        }
    }

    /// `None` while one of the two numbers is unknown, also when the conditions
    /// were changed under the work.
    pub(super) fn conditions_met(&self) -> Option<ConditionsMet> {
        if self.criteria_change.is_some() {
            return None;
        }
        let ids = &self.acceptance_snapshot.as_ref()?.ids;
        let confirmed = self.review_tally.confirmed.as_ref()?;
        (!ids.is_empty()).then(|| ConditionsMet {
            met: ids.iter().filter(|id| confirmed.contains(id)).count(),
            total: ids.len(),
        })
    }

    pub(super) fn times_sent_back(&self) -> Option<u32> {
        Some(self.review_tally.sent_back).filter(|times| *times > 0)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use crate::scheduler_gate::classify_acceptance_criteria;
    use crate::{SchedulerConfig, SchedulerPrefs, SchedulerState};

    const CRITERIA: &str = "## Acceptance Criteria\n- [x] AC-1: a\n- [x] AC-2: b\n- [ ] AC-3: c\n- [ ] AC-4: d (release-verification)";

    fn verdict(results: &[(&str, bool)]) -> String {
        let word = |pass| if pass { "pass" } else { "fail" };
        let criteria: Vec<_> = (results.iter())
            .map(|(id, pass)| json!({"id": id, "verdict": word(*pass), "evidence": "read"}))
            .collect();
        json!({
            "schema": crate::scheduler_review::REVIEW_VERDICT_SCHEMA,
            "overall": word(results.iter().all(|(_, pass)| *pass)),
            "criteria": criteria,
        })
        .to_string()
    }

    /// What the page reads of the task: its conditions and how often it came back.
    fn told(monitor: &SchedulerState) -> [Value; 2] {
        let status = serde_json::to_value(monitor.status_view()).unwrap();
        let task = &status["autonomous_issues"][0];
        ["conditions", "sent_back"].map(|field| task[field].clone())
    }

    fn snapshot_with_one_more() -> Option<crate::scheduler_gate::CriteriaChange> {
        let now = classify_acceptance_criteria(&format!("{CRITERIA}\n- [ ] AC-5: e"));
        let before = classify_acceptance_criteria(CRITERIA).snapshot();
        let change = before.change_to(&now, "2026-07-02T01:00:00Z");
        assert!(change.is_some());
        change
    }

    #[test]
    fn only_a_review_meets_a_condition_and_a_commit_is_sent_back_once() {
        let mut monitor =
            SchedulerState::with_prefs(SchedulerConfig::default(), SchedulerPrefs::default());
        let snapshot = classify_acceptance_criteria(CRITERIA).snapshot();
        monitor.capture_acceptance_snapshot(7, snapshot.clone());
        monitor.begin_review(7, 70, "one");
        assert_eq!(
            told(&monitor),
            [Value::Null, Value::Null],
            "the marks of the agent count for nothing"
        );

        let one = verdict(&[("AC-1", true), ("AC-2", false), ("AC-9", true)]);
        for _ in 0..2 {
            assert_eq!(monitor.apply_review_verdict(7, "one", &one), Some(false));
            assert_eq!(told(&monitor), [json!({"met": 1, "total": 4}), json!(1)]);
        }
        // The work goes on, also in a gwt that was opened again.
        let saved = serde_json::to_string(&monitor.prefs()).unwrap();
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            serde_json::from_str(&saved).unwrap(),
        );
        monitor.capture_acceptance_snapshot(7, snapshot);
        monitor.begin_review(7, 70, "two");
        assert_eq!(told(&monitor), [json!({"met": 1, "total": 4}), json!(1)]);

        assert_eq!(monitor.apply_review_verdict(7, "two", "?"), Some(false));
        assert_eq!(
            told(&monitor),
            [Value::Null, json!(2)],
            "nobody can read it"
        );

        monitor.begin_review(7, 70, "three");
        let passed = [("AC-1", true), ("AC-2", true), ("AC-3", true)];
        let three = verdict(&passed);
        assert_eq!(monitor.apply_review_verdict(7, "three", &three), Some(true));
        assert_eq!(told(&monitor), [json!({"met": 3, "total": 4}), json!(2)]);

        // The review of one slice says nothing about the conditions.
        let record = monitor.autonomous_record_mut(7);
        let of = |id: &str| [id.to_string()];
        assert!(record.judges_conditions(&of("AC-2")) && !record.judges_conditions(&of("T-1")));
        // Somebody edits the conditions while the agent works.
        record.criteria_change = snapshot_with_one_more();
        assert_eq!(told(&monitor), [Value::Null, json!(2)]);
        monitor.autonomous_record_mut(7).criteria_change = None;

        let other = classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-1: other");
        monitor.capture_acceptance_snapshot(7, other.snapshot());
        assert_eq!(told(&monitor), [Value::Null, json!(2)]);
    }
}
