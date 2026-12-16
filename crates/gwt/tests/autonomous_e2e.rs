//! SPEC #3200 T-100 — end-to-end verification of the autonomous Issues
//! decision loop. This drives a complete autonomous resolution through every
//! phase (eligibility → Implementing → Reviewing → gate → Delivering → merge)
//! and asserts the core SAFETY property: the loop reaches a merge ONLY when the
//! full strong gate passes, and escalates / retries / waits on every failure.
//!
//! The real `gh` subprocess and agent spawn are thin adapters (separately
//! injectable-tested); this exercises the dangerous part — the decision pipeline
//! — deterministically, with no network.

use gwt::issue_monitor_authz::merged_sha_matches_reviewed;
use gwt::issue_monitor_gate::{
    evaluate_autonomous_gate, route_autonomous_gate, GateAction, GateDecision,
};
use gwt::{
    AutonomousPhase, EligibilityDecision, IssueMonitorConfig, IssueMonitorIssue,
    IssueMonitorIssueState, IssueMonitorPrefs, IssueMonitorState, MonitorInboxState,
};
use gwt_git::branch_protection::BranchProtectionStatus;

const BODY: &str = "## Acceptance Criteria\n- [ ] AC-1: the API returns 200\n";
const SHA: &str = "abc123";

fn auto_issue(number: u64) -> IssueMonitorIssue {
    IssueMonitorIssue {
        author_login: None,
        number,
        title: format!("Issue {number}"),
        labels: vec!["auto-merge".to_string()],
        state: IssueMonitorIssueState::Open,
        body: Some(BODY.to_string()),
        url: None,
        readiness: gwt::IssueMonitorReadiness::NotApplicable,
        updated_at: Some("2026-06-29T00:00:00Z".to_string()),
    }
}

fn completed_auto_spec(number: u64) -> IssueMonitorIssue {
    let mut issue = auto_issue(number);
    issue.body = Some(format!(
        "<!-- gwt-spec id={} version=1 -->\n{}",
        issue.number,
        issue.body.as_deref().unwrap_or_default()
    ));
    issue.readiness = gwt::IssueMonitorReadiness::ReadyWithCompletedTasks;
    issue
}

fn verified() -> BranchProtectionStatus {
    BranchProtectionStatus::Verified {
        required_checks: vec!["build".to_string()],
    }
}

fn pass_rollup() -> &'static str {
    r#"[{"name":"build","status":"COMPLETED","conclusion":"SUCCESS"}]"#
}

fn autonomous_monitor() -> IssueMonitorState {
    test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        IssueMonitorPrefs {
            autonomous_mode: true,
            ..IssueMonitorPrefs::default()
        },
    )
}

/// Drive an issue from eligibility through Implementing + Reviewing with a
/// passing verdict, leaving it ready for the gate.
fn drive_to_reviewed(
    monitor: &mut IssueMonitorState,
    issue: &IssueMonitorIssue,
    review_passes: bool,
) {
    monitor.terminal_queue_push(&[issue.number], "operator", "2026-06-29T00:00:00Z");
    // Scan the queued issue so inbox-state transitions are visible.
    gwt::scan_issue_monitor_candidates(
        monitor,
        std::slice::from_ref(issue),
        "2026-06-29T00:00:00Z",
    );
    let decision = monitor.prepare_autonomous_candidate(issue, &verified(), "2026-06-29T00:00:00Z");
    assert_eq!(decision, EligibilityDecision::Eligible, "eligible to start");
    assert_eq!(
        monitor.autonomous_record(issue.number).unwrap().phase,
        AutonomousPhase::Implementing,
    );
    // Implementation produced a PR at SHA.
    monitor.begin_review(issue.number, 99, SHA);
    assert_eq!(
        monitor.autonomous_record(issue.number).unwrap().phase,
        AutonomousPhase::Reviewing,
    );
    // Independent review reports a verdict for that SHA (daemon-judged).
    monitor.record_review_verdict(issue.number, review_passes);
}

#[test]
fn full_pass_reaches_deliver_and_requeues_an_open_issue_only_on_sha_match() {
    let mut monitor = autonomous_monitor();
    let issue = auto_issue(42);
    drive_to_reviewed(&mut monitor, &issue, true);

    // Gate assembly + routing: all conditions hold ⇒ Deliver.
    let inputs = monitor
        .autonomous_gate_inputs(
            42,
            verified(),
            pass_rollup(),
            SHA,
            BODY,
            gwt_git::pr_status::PrMergeability::Mergeable,
        )
        .expect("gate ready once verdict is in");
    assert_eq!(evaluate_autonomous_gate(&inputs), GateDecision::Pass);
    assert_eq!(route_autonomous_gate(&inputs), GateAction::Deliver);

    monitor.begin_delivering(42);
    assert_eq!(
        monitor.autonomous_record(42).unwrap().phase,
        AutonomousPhase::Delivering,
    );

    // Merge watch: merged SHA must equal the reviewed SHA before completing.
    assert!(
        merged_sha_matches_reviewed(SHA, SHA),
        "merged==reviewed ⇒ may complete",
    );
    monitor.record_merged(42);
    assert_eq!(
        monitor.inbox_item(42).map(|i| i.state),
        Some(MonitorInboxState::Queued),
    );
    assert_eq!(monitor.queued_issue_numbers(), vec![42]);
    assert_eq!(
        monitor.prefs().queued_launch_session_strategies.get(&42),
        Some(&gwt::IssueMonitorLaunchSessionStrategy::FreshRequired),
    );
    assert!(
        monitor.autonomous_record(42).is_none(),
        "completion clears the record",
    );
    assert!(monitor.autonomous_in_flight_issues().is_empty());
}

#[test]
fn merge_sha_drift_blocks_completion() {
    // SPEC #3200 layer-4: if the SHA that actually merged differs from the
    // reviewed SHA, the loop must NOT treat it as a clean completion.
    assert!(!merged_sha_matches_reviewed(SHA, "def456"));
}

#[test]
fn rejected_review_does_not_reach_deliver() {
    let mut monitor = autonomous_monitor();
    let issue = auto_issue(42);
    drive_to_reviewed(&mut monitor, &issue, false); // review FAILED

    let inputs = monitor
        .autonomous_gate_inputs(
            42,
            verified(),
            pass_rollup(),
            SHA,
            BODY,
            gwt_git::pr_status::PrMergeability::Mergeable,
        )
        .expect("gate ready");
    assert!(matches!(
        evaluate_autonomous_gate(&inputs),
        GateDecision::Fail(_)
    ));
    assert!(matches!(
        route_autonomous_gate(&inputs),
        GateAction::Hold(_)
    ));
}

#[test]
fn acceptance_drift_after_launch_does_not_reach_deliver() {
    let mut monitor = autonomous_monitor();
    let issue = auto_issue(42);
    drive_to_reviewed(&mut monitor, &issue, true);

    // The Issue body was edited after launch (criteria changed).
    let drifted_body = "## Acceptance Criteria\n- [ ] AC-2: a different requirement\n";
    let inputs = monitor
        .autonomous_gate_inputs(
            42,
            verified(),
            pass_rollup(),
            SHA,
            drifted_body,
            gwt_git::pr_status::PrMergeability::Mergeable,
        )
        .expect("gate ready");
    assert!(matches!(
        evaluate_autonomous_gate(&inputs),
        GateDecision::Fail(_)
    ));
    // Issue #3944: the moved spec is implemented by a fresh attempt, not parked.
    assert!(matches!(
        route_autonomous_gate(&inputs),
        GateAction::Remediate(_)
    ));
}

#[test]
fn head_advance_after_review_does_not_reach_deliver() {
    let mut monitor = autonomous_monitor();
    let issue = auto_issue(42);
    drive_to_reviewed(&mut monitor, &issue, true);

    // HEAD advanced: the current head SHA no longer equals the reviewed SHA.
    let inputs = monitor
        .autonomous_gate_inputs(
            42,
            verified(),
            pass_rollup(),
            "def456",
            BODY,
            gwt_git::pr_status::PrMergeability::Mergeable,
        )
        .expect("gate ready");
    assert!(matches!(
        evaluate_autonomous_gate(&inputs),
        GateDecision::Fail(_)
    ));
    // A HEAD advance is agent-remediable (re-review the new SHA).
    assert!(matches!(
        route_autonomous_gate(&inputs),
        GateAction::Remediate(_)
    ));
}

#[test]
fn pending_ci_waits_does_not_merge() {
    let mut monitor = autonomous_monitor();
    let issue = auto_issue(42);
    drive_to_reviewed(&mut monitor, &issue, true);

    let pending_rollup = r#"[{"name":"build","status":"IN_PROGRESS","conclusion":null}]"#;
    let inputs = monitor
        .autonomous_gate_inputs(
            42,
            verified(),
            pending_rollup,
            SHA,
            BODY,
            gwt_git::pr_status::PrMergeability::Mergeable,
        )
        .expect("gate ready");
    assert!(matches!(
        evaluate_autonomous_gate(&inputs),
        GateDecision::Fail(_)
    ));
    assert_eq!(route_autonomous_gate(&inputs), GateAction::WaitForCi);
}

#[test]
fn unverified_branch_protection_blocks_eligibility() {
    // The whole loop never even starts if branch protection is not verified.
    // Issue #3944 AC-4: the row is `not_ready` with the cause named, re-checked
    // on the next scan — never parked as needs_human.
    let mut monitor = autonomous_monitor();
    let issue = auto_issue(42);
    monitor.terminal_queue_push(&[issue.number], "operator", "2026-06-29T00:00:00Z");
    gwt::scan_issue_monitor_candidates(
        &mut monitor,
        std::slice::from_ref(&issue),
        "2026-06-29T00:00:00Z",
    );
    let decision = monitor.prepare_autonomous_candidate(
        &issue,
        &BranchProtectionStatus::Absent,
        "2026-06-29T00:00:00Z",
    );
    assert!(matches!(decision, EligibilityDecision::NotReady(_)));
    assert_eq!(
        monitor.inbox_item(42).map(|i| i.state),
        Some(MonitorInboxState::NotReady),
    );
    assert!(monitor
        .inbox_item(42)
        .and_then(|i| i.exclusion_reason.as_deref())
        .is_some_and(|reason| reason.contains("branch protection")));
    assert_ne!(
        monitor.autonomous_record(42).map(|r| r.phase),
        Some(AutonomousPhase::NeedsHuman),
    );
    assert!(
        monitor.queued_issue_numbers().is_empty(),
        "a not-ready row is not launchable"
    );
}

#[test]
fn gate_not_ready_until_verdict_returns() {
    let mut monitor = autonomous_monitor();
    let issue = auto_issue(42);
    monitor.terminal_queue_push(&[42], "operator", "2026-06-29T00:00:00Z");
    let decision =
        monitor.prepare_autonomous_candidate(&issue, &verified(), "2026-06-29T00:00:00Z");
    assert_eq!(decision, EligibilityDecision::Eligible);
    monitor.begin_review(42, 99, SHA); // verdict pending
    assert!(
        monitor
            .autonomous_gate_inputs(
                42,
                verified(),
                pass_rollup(),
                SHA,
                BODY,
                gwt_git::pr_status::PrMergeability::Mergeable
            )
            .is_none(),
        "no gate decision while the independent review is still in flight",
    );
}

#[test]
fn default_off_never_enters_the_autonomous_loop() {
    // SPEC #3165 non-regression: with autonomous_mode OFF, an auto-merge-labelled
    // issue is NOT an autonomous candidate and no autonomous state is created.
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    let issue = auto_issue(42);
    let decision =
        monitor.prepare_autonomous_candidate(&issue, &verified(), "2026-06-29T00:00:00Z");
    assert!(matches!(decision, EligibilityDecision::HumanGate(_)));
    assert!(monitor.autonomous_record(42).is_none());
    assert!(monitor.autonomous_in_flight_issues().is_empty());
}

#[test]
fn fr_family_decision_boundaries_are_observable() {
    // SPEC #3200 T-104 / FR-033 testability audit: every autonomous decision
    // boundary must be observable from the outside — via a state transition, an
    // inbox surface, a returned verification value, or an operator notice. One
    // assertion block per FR family; if a future refactor makes a boundary
    // silent, this audit goes RED.
    let mut monitor = autonomous_monitor();
    let issue = completed_auto_spec(42);

    // FR-001/FR-003 (two-stage opt-in): the eligibility DECISION is a returned
    // value, and a non-candidate leaves no autonomous state behind.
    let mut plain = auto_issue(43);
    plain.labels.clear(); // Outside the queue, regardless of the labels.
    let ineligible =
        monitor.prepare_autonomous_candidate(&plain, &verified(), "2026-07-02T00:00:00Z");
    assert!(matches!(ineligible, EligibilityDecision::HumanGate(_)));
    assert!(monitor.autonomous_record(43).is_none());

    // FR-006/FR-014 (eligibility + acceptance snapshot): eligibility is a
    // returned value; the captured snapshot + Implementing phase are state.
    monitor.terminal_queue_push(&[issue.number], "operator", "2026-06-29T00:00:00Z");
    gwt::scan_issue_monitor_candidates(
        &mut monitor,
        std::slice::from_ref(&issue),
        "2026-07-02T00:00:00Z",
    );
    let eligible =
        monitor.prepare_autonomous_candidate(&issue, &verified(), "2026-07-02T00:00:00Z");
    assert_eq!(eligible, EligibilityDecision::Eligible);
    let record = monitor.autonomous_record(42).expect("record created");
    assert_eq!(record.phase, AutonomousPhase::Implementing);
    assert!(record.acceptance_snapshot.is_some(), "snapshot observable");

    // FR-026 (attempt counter) + FR-022/FR-024/FR-029 (transient retry/backoff):
    // the failure outcome is a returned value; the counter, the backoff window,
    // and a warn notice are all observable.
    let outcome = monitor.record_autonomous_failure(42, "transient blip", "2026-07-02T00:10:00Z");
    assert!(matches!(
        outcome,
        gwt::issue_monitor::AutonomousFailureOutcome::Retry { attempt: 1 }
    ));
    assert_eq!(monitor.attempt_count(42), 1);
    assert!(!monitor.retry_ready(42, "2026-07-02T00:10:01Z"));

    // FR-013/FR-025 (stuck/idle detection): the stuck set is a queryable value
    // anchored on the heartbeat.
    monitor.prepare_autonomous_candidate(&issue, &verified(), "2026-07-02T02:00:00Z");
    monitor.complete_active_launch(42, "tab-1::agent-42");
    monitor.record_autonomous_heartbeat(42, "2026-07-02T02:00:00Z");
    assert!(
        monitor
            .stuck_autonomous_issues("2026-07-02T09:00:00Z")
            .contains(&42),
        "stale heartbeat is observable as stuck"
    );

    // FR-009..FR-016 (strong gate): the gate decision and route are returned
    // values bound to the reviewed SHA.
    monitor.begin_review(42, 99, SHA);
    monitor.record_review_verdict(42, true);
    let inputs = monitor
        .autonomous_gate_inputs(
            42,
            verified(),
            pass_rollup(),
            SHA,
            BODY,
            gwt_git::pr_status::PrMergeability::Mergeable,
        )
        .expect("gate ready");
    assert_eq!(evaluate_autonomous_gate(&inputs), GateDecision::Pass);
    assert_eq!(route_autonomous_gate(&inputs), GateAction::Deliver);

    // FR-032/FR-033 (status protocol): mode + per-issue phase/attempts are on
    // the status view.
    let status = monitor.status_view();
    assert!(status.autonomous_mode);
    let summary = status
        .autonomous_issues
        .iter()
        .find(|entry| entry.issue_number == 42)
        .expect("per-issue autonomous summary observable");
    assert_eq!(summary.attempts, 1);

    // FR-017/FR-018 (delivery + layer-4) + FR-034 (notices): arming, the
    // SHA-identity check, and completion are observable; the operator notices
    // for retry / arming / completion are queued for the GUI.
    monitor.begin_delivering(42);
    monitor.record_auto_merge_armed(42); // arm succeeded ⇒ info notice
    assert_eq!(
        monitor.autonomous_record(42).unwrap().phase,
        AutonomousPhase::Delivering
    );
    assert!(merged_sha_matches_reviewed(SHA, SHA));
    monitor.record_merged(42);
    assert_eq!(
        monitor.inbox_item(42).map(|i| i.state),
        Some(MonitorInboxState::Merged)
    );
    let notice_levels: Vec<String> = monitor
        .take_autonomous_notices()
        .into_iter()
        .map(|notice| notice.level)
        .collect();
    for expected in ["warn", "info", "done"] {
        assert!(
            notice_levels.iter().any(|level| level == expected),
            "operator notice `{expected}` observable: {notice_levels:?}"
        );
    }

    // FR-027 as re-scoped by Issue #3944: a failed attempt at the cap is not a
    // human decision. It is requeued at the capped backoff, the PM is asked to
    // steer (warn notice + `steering` on the status view), and the row never
    // reads `needs_human`.
    let mut escalated = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        IssueMonitorPrefs {
            autonomous_mode: true,
            autonomous_tuning: gwt::issue_monitor::AutonomousTuning {
                max_attempts: 1,
                ..Default::default()
            },
            ..IssueMonitorPrefs::default()
        },
    );
    let issue2 = auto_issue(44);
    escalated.terminal_queue_push(&[44], "operator", "2026-07-02T00:00:00Z");
    gwt::scan_issue_monitor_candidates(
        &mut escalated,
        std::slice::from_ref(&issue2),
        "2026-07-02T00:00:00Z",
    );
    escalated.prepare_autonomous_candidate(&issue2, &verified(), "2026-07-02T00:00:00Z");
    escalated.complete_active_launch(44, "tab-1::agent-44");
    let at_cap = escalated.record_autonomous_failure(44, "review rejected", "2026-07-02T00:30:00Z");
    assert_eq!(
        at_cap,
        gwt::issue_monitor::AutonomousFailureOutcome::Retry { attempt: 1 }
    );
    assert_eq!(
        escalated.inbox_item(44).map(|i| i.state),
        Some(MonitorInboxState::Queued)
    );
    let status = escalated.status_view();
    let summary = status
        .autonomous_issues
        .iter()
        .find(|entry| entry.issue_number == 44)
        .expect("issue 44 summarized");
    assert!(!summary.needs_human, "exhaustion is not needs_human");
    assert!(
        summary
            .steering
            .as_ref()
            .is_some_and(|steering| steering.reason.contains("exhausted")),
        "the PM-facing steering request is on the status view: {summary:?}"
    );
    assert!(escalated
        .take_autonomous_notices()
        .iter()
        .any(|notice| notice.level == "warn" && notice.issue_number == 44));

    // FR-002 (kill switch observability): flipping the mode off is visible on
    // the status view.
    escalated.set_autonomous_mode(false);
    assert!(!escalated.status_view().autonomous_mode);
}

// ---------------------------------------------------------------------------
// Issue #4084: idle windows (review verdict published / settled implementation
// window) free their slot within one scan; a missing binding requires two
// distinct canvas observations. A live-but-idle Active record stays on the
// steering path.
// ---------------------------------------------------------------------------

mod idle_windows {
    use super::*;
    use gwt::issue_monitor::IssueMonitorExecutionObservation;
    use gwt::{
        IssueMonitorExecutionSettlement, IssueMonitorIdleKind, IssueMonitorIdleReconciliation,
        IssueMonitorWindowObservation, IssueMonitorWindowSnapshot, WindowState,
    };
    use std::collections::BTreeMap;

    /// Issue #4328: the launch ACK carries the instant it was confirmed, and a
    /// canvas observation only judges a binding it was captured after. Issue
    /// #4244 also retains registration for five minutes, so dead recovery is
    /// observed after that grace has expired.
    const LAUNCHED_AT: &str = "2026-09-07T03:54:00Z";
    const NOW: &str = "2026-09-07T04:00:00Z";
    const LATER: &str = "2026-09-07T04:00:01Z";

    fn settlements(
        entries: &[(u64, IssueMonitorExecutionSettlement)],
    ) -> BTreeMap<u64, IssueMonitorExecutionObservation> {
        entries
            .iter()
            .map(|(number, settlement)| {
                (
                    *number,
                    IssueMonitorExecutionObservation {
                        settlement: *settlement,
                        reaped_at: None,
                        process_held: false,
                        process_hold_proven: false,
                        holder_host_dead: false,
                        dead_holder_hosts: Default::default(),
                        held_holder_session_id: None,
                        exited_holder_session_id: None,
                    },
                )
            })
            .collect()
    }

    fn idle_monitor() -> IssueMonitorState {
        test_monitor_with_prefs(
            IssueMonitorConfig::default(),
            IssueMonitorPrefs {
                enabled: true,
                autonomous_mode: true,
                max_active_agents: 1,
                max_active_agents_mode: gwt::issue_monitor::IssueMonitorMaxActiveMode::Manual,
                ..IssueMonitorPrefs::default()
            },
        )
    }

    fn observation(
        window_id: &str,
        issue_number: u64,
        status: WindowState,
        review_dispatch: bool,
    ) -> IssueMonitorWindowObservation {
        IssueMonitorWindowObservation {
            monitor_owned: false,
            window_id: window_id.to_string(),
            issue_number: Some(issue_number),
            status,
            review_dispatch,
            hold_reason: None,
            last_output_at: None,
            session_id: None,
        }
    }

    fn snapshot(windows: Vec<IssueMonitorWindowObservation>) -> IssueMonitorWindowSnapshot {
        IssueMonitorWindowSnapshot {
            project_tab_id: "tab-1".to_string(),
            observed_at: NOW.to_string(),
            windows,
        }
    }

    fn reconcile_missing_binding_after_two_distinct_scans(
        monitor: &mut IssueMonitorState,
        settlements: &BTreeMap<u64, IssueMonitorExecutionObservation>,
    ) -> IssueMonitorIdleReconciliation {
        monitor.record_window_snapshot(snapshot(Vec::new()));
        for phase in ["first absence", "replayed canvas"] {
            let outcome = monitor.reconcile_idle_windows(settlements, NOW);
            assert!(outcome.released.is_empty(), "{phase}");
            assert!(outcome.requeued.is_empty(), "{phase}");
            assert_eq!(monitor.active_count(), 1, "{phase}: the slot stays held");
        }
        let mut newer = snapshot(Vec::new());
        newer.observed_at = LATER.to_string();
        monitor.record_window_snapshot(newer);
        monitor.reconcile_idle_windows(settlements, LATER)
    }

    /// Launch `launched` into the single slot with `queued` waiting behind it.
    fn launched_with_queue(launched: u64, queued: u64, window_id: &str) -> IssueMonitorState {
        let mut monitor = idle_monitor();
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(&[launched, queued], "operator", LAUNCHED_AT);
        gwt::scan_issue_monitor_candidates(
            &mut monitor,
            &[auto_issue(launched), auto_issue(queued)],
            LAUNCHED_AT,
        );
        monitor.complete_active_launch_at(launched, window_id, LAUNCHED_AT);
        assert_eq!(monitor.active_count(), 1);
        assert_eq!(monitor.queued_issue_numbers(), vec![queued]);
        assert!(
            monitor.next_launch_request(NOW).is_none(),
            "the slot is held before the idle window is released"
        );
        monitor
    }

    fn assert_slot_freed_for_queue_head(
        monitor: &mut IssueMonitorState,
        released: u64,
        queued: u64,
        kind: IssueMonitorIdleKind,
        settlements: &BTreeMap<u64, IssueMonitorExecutionObservation>,
    ) {
        let outcome = monitor.reconcile_idle_windows(settlements, NOW);
        assert_eq!(outcome.released, vec![released], "{kind:?}");
        assert_eq!(
            outcome
                .idle_windows
                .iter()
                .map(|idle| idle.idle_kind)
                .collect::<Vec<_>>(),
            vec![kind]
        );
        assert_eq!(monitor.active_count(), 0, "{kind:?}: the slot is free");
        assert_eq!(
            monitor.queued_issue_numbers(),
            vec![queued],
            "{kind:?}: the released Issue is not requeued"
        );
        assert_eq!(
            monitor
                .next_launch_request(NOW)
                .map(|request| request.issue_number),
            Some(queued),
            "{kind:?}: the queue head is admitted in the same scan"
        );
        assert_eq!(
            monitor.inbox_item(released).map(|item| item.state),
            Some(MonitorInboxState::Launched),
            "{kind:?}: the released row stays out of the queue"
        );
    }

    #[test]
    fn review_window_idle_after_verdict_frees_the_slot_within_one_scan() {
        let mut monitor = launched_with_queue(41, 51, "tab-1::review-41");
        monitor.begin_review(41, 410, SHA);
        monitor.record_review_verdict(41, true);
        monitor.record_window_snapshot(snapshot(vec![observation(
            "tab-1::review-41",
            41,
            WindowState::Idle,
            true,
        )]));
        assert_slot_freed_for_queue_head(
            &mut monitor,
            41,
            51,
            IssueMonitorIdleKind::ReviewVerdictPublished,
            &BTreeMap::new(),
        );
        assert_eq!(
            monitor
                .take_pending_idle_pane_closes()
                .into_iter()
                .map(|close| close.window_id)
                .collect::<Vec<_>>(),
            vec!["tab-1::review-41".to_string()]
        );
    }

    #[test]
    fn settled_implementation_window_idle_frees_the_slot_within_one_scan() {
        let mut monitor = launched_with_queue(42, 52, "tab-1::impl-42");
        monitor.record_window_snapshot(snapshot(vec![observation(
            "tab-1::impl-42",
            42,
            WindowState::Idle,
            false,
        )]));
        assert_slot_freed_for_queue_head(
            &mut monitor,
            42,
            52,
            IssueMonitorIdleKind::ExecutionSettled,
            &settlements(&[(42, IssueMonitorExecutionSettlement::Completed)]),
        );
        assert_eq!(
            monitor
                .take_pending_idle_pane_closes()
                .into_iter()
                .map(|close| close.window_id)
                .collect::<Vec<_>>(),
            vec!["tab-1::impl-42".to_string()]
        );
    }

    #[test]
    fn dead_binding_frees_the_slot_after_two_distinct_scans() {
        let mut monitor = launched_with_queue(43, 53, "tab-1::dead-43");
        let outcome =
            reconcile_missing_binding_after_two_distinct_scans(&mut monitor, &BTreeMap::new());
        assert_eq!(outcome.released, vec![43]);
        assert_eq!(outcome.requeued, vec![43]);
        assert_eq!(
            outcome.idle_windows[0].idle_kind,
            IssueMonitorIdleKind::BindingDead
        );
        assert_eq!(monitor.active_count(), 0);
        assert_eq!(
            monitor.queued_issue_numbers(),
            vec![43, 53],
            "recovery preserves the operator's terminal queue order"
        );
        assert_eq!(
            monitor.inbox_item(43).map(|item| item.state),
            Some(MonitorInboxState::Queued),
            "the still-open owner is queued even without an execution record"
        );
        assert_eq!(
            monitor
                .next_launch_request(LATER)
                .map(|request| request.issue_number),
            Some(43),
            "the terminal queue head is admitted when the missing binding is confirmed"
        );
        assert!(
            monitor.take_pending_idle_pane_closes().is_empty(),
            "there is no pane to close for a dead binding"
        );
    }

    /// Issue #4131: the auto-update-restart shape as production actually
    /// presents it. The restart kills the pane before the holder can settle
    /// anything, and the generation reaper — which runs earlier in the same
    /// scan — records `Blocked` on its behalf, so the classifier sees
    /// `Interrupted`, never `Active`. The slot must come back *and* the
    /// interrupted Issue must become a launch candidate again — without a PM
    /// `issue.monitor.stop` and without passing through `needs_human`.
    #[test]
    fn a_restart_killed_pane_frees_its_slot_and_requeues_its_own_issue() {
        let mut monitor = launched_with_queue(43, 53, "tab-1::dead-43");
        let outcome = reconcile_missing_binding_after_two_distinct_scans(
            &mut monitor,
            &settlements(&[(43, IssueMonitorExecutionSettlement::Interrupted)]),
        );
        assert_eq!(outcome.released, vec![43]);
        assert_eq!(outcome.requeued, vec![43]);
        assert_eq!(monitor.active_count(), 0, "the slot is free");
        assert_eq!(
            monitor.inbox_item(43).map(|item| item.state),
            Some(MonitorInboxState::Queued),
            "the interrupted Issue is queued, never parked for a human"
        );
        assert!(monitor.queued_issue_numbers().contains(&43));
        assert!(
            monitor.next_launch_request(LATER).is_some(),
            "the freed slot admits a launch in the same scan"
        );
    }

    /// Issue #4131: the same recovery on an attended host. `autonomous_mode` is
    /// off, so the kinds that end a live pane stay gated — but a binding whose
    /// pane is already gone is still released, because leaving it held is how
    /// an auto-update restart used to leak every slot it took.
    #[test]
    fn a_dead_binding_frees_its_slot_with_autonomous_mode_off() {
        let mut monitor = launched_with_queue(43, 53, "tab-1::dead-43");
        monitor.set_autonomous_mode(false);
        let outcome = reconcile_missing_binding_after_two_distinct_scans(
            &mut monitor,
            &settlements(&[(43, IssueMonitorExecutionSettlement::Interrupted)]),
        );
        assert_eq!(outcome.released, vec![43]);
        assert_eq!(outcome.requeued, vec![43]);
        assert_eq!(monitor.active_count(), 0);
        assert!(monitor.queued_issue_numbers().contains(&43));
    }

    /// Issue #4131 (PR #4139 review): the recovery above runs precisely when
    /// `autonomous_mode` is off, so reporting it through the mode-gated notice
    /// queue drops every message it produces. An operator who never asked for
    /// autonomous mode still has to learn that the Monitor took a slot back and
    /// requeued the Issue behind their back.
    #[test]
    fn a_dead_binding_recovery_reports_itself_with_autonomous_mode_off() {
        let mut monitor = launched_with_queue(43, 53, "tab-1::dead-43");
        monitor.set_autonomous_mode(false);
        let outcome = reconcile_missing_binding_after_two_distinct_scans(
            &mut monitor,
            &settlements(&[(43, IssueMonitorExecutionSettlement::Interrupted)]),
        );
        assert_eq!(outcome.released, vec![43]);
        assert_eq!(outcome.requeued, vec![43]);
        let notices = monitor.take_autonomous_notices();
        assert!(
            notices.iter().any(|notice| notice.issue_number == 43
                && notice.message.contains("released idle window")),
            "the released slot is reported: {notices:?}"
        );
        assert!(
            notices
                .iter()
                .any(|notice| notice.issue_number == 43 && notice.message.contains("requeued")),
            "the requeue is reported: {notices:?}"
        );
    }

    #[test]
    fn active_record_with_idle_pane_keeps_its_slot() {
        let mut monitor = launched_with_queue(44, 54, "tab-1::stuck-44");
        monitor.record_window_snapshot(snapshot(vec![observation(
            "tab-1::stuck-44",
            44,
            WindowState::Idle,
            false,
        )]));
        let outcome = monitor.reconcile_idle_windows(
            &settlements(&[(44, IssueMonitorExecutionSettlement::Active)]),
            NOW,
        );
        assert!(outcome.released.is_empty());
        assert_eq!(
            outcome
                .idle_windows
                .iter()
                .map(|idle| idle.idle_kind)
                .collect::<Vec<_>>(),
            vec![IssueMonitorIdleKind::StuckUnknown]
        );
        assert_eq!(monitor.active_count(), 1);
        assert!(monitor.next_launch_request(NOW).is_none());
        assert!(monitor.take_pending_idle_pane_closes().is_empty());
    }
}

// These lifecycle fixtures model an ordinary repository with resolved provenance.
fn test_monitor(config: gwt::IssueMonitorConfig) -> gwt::IssueMonitorState {
    let mut monitor = gwt::IssueMonitorState::new(config);
    monitor.set_source_repository(Some(("example", "repo")));
    monitor
}
fn test_monitor_with_prefs(
    config: gwt::IssueMonitorConfig,
    prefs: gwt::IssueMonitorPrefs,
) -> gwt::IssueMonitorState {
    let mut monitor = gwt::IssueMonitorState::with_prefs(config, prefs);
    monitor.set_source_repository(Some(("example", "repo")));
    monitor
}
