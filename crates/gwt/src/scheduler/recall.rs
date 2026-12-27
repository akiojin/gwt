//! Delivered tasks that wait to be checked, right after a start
//! (issue-completion-settlement FR-034).
//!
//! The list of tasks is not saved. A running project reads it from GitHub at
//! once, but a stopped one reads nothing by itself, so the checks that wait for
//! the person would be gone from every screen until the project runs again.
use super::*;

impl SchedulerState {
    /// Show the delivered tasks again from the Issues saved on this computer.
    /// Nothing is read from GitHub, and nothing is queued or started.
    pub(crate) fn recall_delivered_tasks(&mut self, project_root: &Path) {
        let waiting: Vec<_> = self
            .merged_issue_settlements
            .values()
            .filter(|settlement| {
                self.inbox_item(settlement.issue_number).is_none()
                    && !self.issue_is_closed(settlement.issue_number)
            })
            .filter_map(|settlement| {
                let (state, reason) = delivered_wait(&settlement.action)?;
                Some((
                    settlement.issue_number,
                    settlement.action.clone(),
                    state,
                    reason,
                ))
            })
            .collect();
        if waiting.is_empty() {
            return;
        }
        let Some(cache) = crate::issue_cache::issue_cache_root_for_repo_path(project_root) else {
            return;
        };
        for (number, action, state, reason) in waiting {
            let Some(issue) = crate::scheduler_worker::load_cached_scheduler_candidate(
                &cache, number,
            )
            .filter(|issue| {
                issue.state == SchedulerIssueState::Open && only_checks_remain(&action, issue)
            }) else {
                continue;
            };
            self.inbox.push(SchedulerInboxItem {
                stuck: None,
                own_checks: 0,
                criteria_change: None,
                start_waits: Vec::new(),
                dependency: None,
                launch_plan: None,
                issue,
                state,
                claim_id: None,
                blocked_by_owner: None,
                claim_expires_at: None,
                blocked_by_claim_id: None,
                claim_block_issue_updated_at: None,
                launched_window_id: None,
                error_message: None,
                exclusion_reason: Some(reason.into()),
            });
        }
    }
}

/// The state and the reason of a delivered Issue that only waits to be measured
/// or checked, by how its delivery was settled.
pub(super) fn delivered_wait(
    action: &MergedIssueSettlementAction,
) -> Option<(MonitorInboxState, &'static str)> {
    match action {
        MergedIssueSettlementAction::AwaitMeasurement { .. } => Some((
            MonitorInboxState::AwaitingMeasurement,
            "Only measurement evidence remains; update acceptance after measurement or explicitly return to queue.",
        )),
        MergedIssueSettlementAction::AwaitVerification { .. } => Some((
            MonitorInboxState::AwaitingVerification,
            "Implementation delivered; only checks after the merge remain: on a release, on another host, or by the owner. Update acceptance after verification or explicitly return to queue.",
        )),
        _ => None,
    }
}

/// Whether the Issue still says what it said when its delivery was settled.
pub(super) fn only_checks_remain(
    action: &MergedIssueSettlementAction,
    issue: &SchedulerIssue,
) -> bool {
    let criteria =
        crate::scheduler_gate::classify_acceptance_criteria(issue.body.as_deref().unwrap_or(""));
    match action {
        MergedIssueSettlementAction::AwaitVerification { unmet } => {
            criteria.unchecked == *unmet && criteria.only_external_verification_remaining()
        }
        MergedIssueSettlementAction::AwaitMeasurement { .. } => {
            criteria.only_measurement_remaining()
        }
        _ => false,
    }
}

/// A repository at `root` whose delivered Issues #7 to #10 were settled to wait
/// for the person. Only #7 still does: #8 is closed, #9 is checked, and #10 is
/// not saved on this computer.
#[cfg(test)]
pub(crate) fn delivered_tasks_for_test(root: &Path) -> Vec<MergedIssueSettlement> {
    use gwt_github::IssueState::{Closed, Open};
    std::fs::create_dir_all(root).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/project.git",
        ],
    ] {
        assert!(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap()
            .success());
    }
    let cache =
        gwt_github::Cache::new(crate::issue_cache::issue_cache_root_for_repo_path(root).unwrap());
    const BODY: &str =
        "## Acceptance Criteria\n- [x] AC-1: saves\n- [ ] AC-2: The list reads well (visual)\n";
    for (number, body, state) in [
        (7, BODY.to_string(), Open),
        (8, BODY.to_string(), Closed),
        (9, BODY.replace("[ ]", "[x]"), Open),
    ] {
        cache
            .write_snapshot(&gwt_github::IssueSnapshot {
                number: IssueNumber(number),
                title: format!("Task {number}"),
                body,
                labels: Vec::new(),
                state,
                updated_at: gwt_github::UpdatedAt::new("2026-12-26T00:00:00Z"),
                comments: Vec::new(),
                author_login: None,
            })
            .unwrap();
    }
    (7..=10)
        .map(|issue_number| MergedIssueSettlement {
            issue_number,
            pr_number: 31,
            merge_sha: Some("aaa".into()),
            action: MergedIssueSettlementAction::AwaitVerification {
                unmet: vec!["AC-2".into()],
            },
            settled_at: "2026-12-26T00:00:00Z".into(),
            verification_declaration: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AC-027: a stopped project still shows, after a restart, what waits for
    /// the person's check, whichever switch is off.
    #[test]
    fn a_stopped_project_keeps_what_the_person_has_to_check_after_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        let settled = delivered_tasks_for_test(&root);
        for (enabled, autonomous_mode) in
            [(false, true), (false, false), (true, false), (true, true)]
        {
            let mut monitor = SchedulerState::with_prefs(
                SchedulerConfig::default(),
                SchedulerPrefs {
                    enabled,
                    autonomous_mode,
                    merged_issue_settlements: settled.clone().into(),
                    ..SchedulerPrefs::default()
                },
            );
            let before = monitor.prefs();
            for _ in 0..2 {
                monitor.recall_delivered_tasks(&root);
            }
            let rows = monitor.inbox_view_at("2026-12-26T01:00:00Z");
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0].issue.number, 7);
            assert_eq!(rows[0].own_checks, 1);
            assert_eq!(rows[0].state, MonitorInboxState::AwaitingVerification);
            assert!(monitor.queued_issue_numbers().is_empty());
            assert_eq!(monitor.prefs(), before, "nothing is decided by showing it");
        }
    }
}
