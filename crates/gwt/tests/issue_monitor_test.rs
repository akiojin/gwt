use gwt::autonomous_handoff::{
    AutonomousExecutionContext, AutonomousHandoffState, AutonomousQuestionHandoff,
    ExtractedQuestion,
};
use gwt::issue_monitor::{
    github_auth_setup_message, is_auto_improve_candidate, is_legacy_git_launch_failure_for_project,
    issue_monitor_launch_prompt, load_issue_monitor_prefs, mutate_issue_monitor_prefs_recovering,
    save_issue_monitor_prefs, scan_issue_monitor_candidates,
    scan_issue_monitor_candidates_with_provenance, AutonomousIssueRecord, AutonomousPhase,
    IssueClosureEvidence, IssueClosureRecord, IssueClosureState, IssueMonitorCandidateSource,
    IssueMonitorConfig, IssueMonitorFailedIssue, IssueMonitorIssue, IssueMonitorIssueState,
    IssueMonitorPrefs, IssueMonitorReadiness, IssueMonitorState, IssueMonitorUpdateDrainReason,
    MonitorInboxState, LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
};
use gwt::issue_monitor_worker::{
    scan_loaded_issue_monitor_candidates, LoadedIssueMonitorCandidates,
};
use gwt::IssueMonitorRequeueOutcome;
use gwt::LinkedIssueKind;
use gwt_github::issue_auto_claim::{render_claim_comment, ClaimComment, ClaimStatus};
use gwt_github::{
    CommentId, CommentSnapshot, FakeIssueClient, IssueNumber, IssueSnapshot, IssueState, UpdatedAt,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

// Lifecycle tests schedule their exact fixture issues before scanning; queue
// admission itself is tested against the raw scanner in the unit suite.
fn admit_test_candidates(monitor: &mut IssueMonitorState, issues: &[IssueMonitorIssue], now: &str) {
    monitor.terminal_queue_push(
        &issues.iter().map(|issue| issue.number).collect::<Vec<_>>(),
        "test",
        now,
    );
    monitor.set_priority_order(monitor.prefs().priority_order);
}

fn scan_queued_candidates(
    monitor: &mut IssueMonitorState,
    issues: &[IssueMonitorIssue],
    now: &str,
) -> gwt::issue_monitor::IssueMonitorScanSummary {
    admit_test_candidates(monitor, issues, now);
    scan_issue_monitor_candidates(monitor, issues, now)
}

fn scan_queued_candidates_with_provenance(
    monitor: &mut IssueMonitorState,
    issues: &[IssueMonitorIssue],
    source: IssueMonitorCandidateSource,
    root: &Path,
    now: &str,
) -> gwt::issue_monitor::IssueMonitorScanSummary {
    admit_test_candidates(monitor, issues, now);
    scan_issue_monitor_candidates_with_provenance(monitor, issues, source, root, now)
}

fn spec_issue(number: u64, labels: &[&str]) -> IssueMonitorIssue {
    let mut entry = issue(number, labels);
    entry.body = Some(format!(
        "<!-- gwt-spec id={number} version=1 -->\nBody {number}"
    ));
    entry
}
fn issue(number: u64, labels: &[&str]) -> IssueMonitorIssue {
    IssueMonitorIssue {
        author_login: None,
        number,
        title: format!("Issue {number}"),
        labels: labels.iter().map(|label| (*label).to_string()).collect(),
        state: IssueMonitorIssueState::Open,
        readiness: IssueMonitorReadiness::NotApplicable,
        body: Some(format!("Body {number}")),
        url: Some(format!("https://github.com/example/repo/issues/{number}")),
        updated_at: Some("2026-08-01T00:00:00Z".to_string()),
    }
}

fn github_issue_number(number: u64, comments: Vec<CommentSnapshot>) -> IssueSnapshot {
    IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: format!("Improve monitor {number}"),
        body: String::new(),
        labels: vec!["auto-improve".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t1"),
        comments,
    }
}

fn github_issue(comments: Vec<CommentSnapshot>) -> IssueSnapshot {
    github_issue_number(42, comments)
}

fn claim_comment(owner: &str) -> CommentSnapshot {
    let claim = ClaimComment {
        comment_id: Some(CommentId(9)),
        claim_id: "claim-other".to_string(),
        owner: owner.to_string(),
        issue_number: 42,
        status: ClaimStatus::Active,
        heartbeat_at: "2026-06-23T10:00:00Z".to_string(),
        expires_at: "2026-06-23T10:30:00Z".to_string(),
        launched_work_id: Some("work/issue-42".to_string()),
    };
    CommentSnapshot {
        id: CommentId(9),
        body: render_claim_comment(&claim),
        updated_at: UpdatedAt::new("t1"),
        origin: None,
    }
}

fn legacy_3272_failure(project_root: &Path) -> String {
    format!(
        "Current branch is unavailable: Git error: Not a git repository: {}",
        project_root.display()
    )
}

fn init_resolvable_git_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().expect("tempdir");
    let init = gwt_core::process::hidden_command("git")
        .args(["init", "-b", "develop"])
        .arg(repo.path())
        .output()
        .expect("git init starts");
    assert!(
        init.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let commit = gwt_core::process::hidden_command("git")
        .args([
            "-c",
            "user.name=gwt test",
            "-c",
            "user.email=gwt-test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ])
        .current_dir(repo.path())
        .output()
        .expect("git commit starts");
    assert!(
        commit.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&commit.stderr)
    );
    repo
}

fn legacy_failed_prefs(project_root: &Path, issue_number: u64) -> IssueMonitorPrefs {
    IssueMonitorPrefs {
        enabled: true,
        legacy_git_launch_failure_migration_version: 0,
        failed_issues: vec![IssueMonitorFailedIssue {
            issue_number,
            message: legacy_3272_failure(project_root),
            window_id: None,
        }],
        ..IssueMonitorPrefs::default()
    }
}

fn needs_human_monitor(issue_number: u64) -> IssueMonitorState {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.terminal_queue_push(&[issue_number], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(issue_number, &["bug"]));
    monitor.escalate_to_needs_human(
        issue_number,
        gwt::NeedsHumanKind::UserChoiceRequired,
        "operator decision required",
    );
    monitor
}

fn question_handoff(
    handoff_id: &str,
    issue_number: u64,
    state: AutonomousHandoffState,
    delivered_at: Option<&str>,
) -> AutonomousQuestionHandoff {
    let mut handoff = AutonomousQuestionHandoff::new(
        handoff_id.to_string(),
        &AutonomousExecutionContext {
            issue_number,
            session_id: format!("session-{issue_number}"),
        },
        "codex",
        "request_user_input",
        ExtractedQuestion {
            question: "Proceed?".to_string(),
            options: Vec::new(),
        },
        "2026-08-20T00:00:00Z",
    );
    handoff.state = state;
    handoff.delivered_at = delivered_at.map(str::to_string);
    handoff
}

#[test]
fn monitor_config_defaults_to_disabled_and_requires_explicit_queue_membership() {
    let config = IssueMonitorConfig::default();

    assert!(!config.enabled);
    assert!(!is_auto_improve_candidate(&issue(1, &["bug"]), false));
    assert!(is_auto_improve_candidate(&issue(1, &["bug"]), true));
    assert!(is_auto_improve_candidate(
        &issue(2, &["auto-improve"]),
        true
    ));

    let mut closed = issue(3, &["auto-improve"]);
    closed.state = IssueMonitorIssueState::Closed;
    assert!(!is_auto_improve_candidate(&closed, true));
}

/// Issue #5080 AC-1/4/5: observation covers the queue-label census even
/// when this terminal admitted only a subset. These are the three incidents.
#[test]
fn queue_label_inbox_coverage_preserves_the_missing_membership_family() {
    for (total, admitted) in [(50, 28), (204, 89), (287, 48)] {
        let mut monitor = test_monitor(IssueMonitorConfig::default());
        let issues = (1..=total)
            .map(|number| issue(number, &["bug", "gwt-queued"]))
            .collect::<Vec<_>>();
        let members = (1..=admitted).collect::<Vec<_>>();
        monitor.terminal_queue_push(&members, "test", "2026-10-07T00:00:00Z");
        scan_issue_monitor_candidates(&mut monitor, &issues, "2026-10-07T00:01:00Z");
        let status = serde_json::to_value(monitor.agent_status()).unwrap();
        assert_eq!(status["inbox"].as_array().unwrap().len(), total as usize);
        assert_eq!(status["inbox_coverage"]["github_target_count"], total);
        assert_eq!(status["inbox_coverage"]["inbox_row_count"], total);
        assert_eq!(
            status["inbox_coverage"]["missing_issue_numbers"],
            serde_json::json!([])
        );
        assert_eq!(monitor.local_terminal_queue_numbers(), members);
        assert_eq!(monitor.queued_issue_numbers(), members);
        let unselected = monitor.inbox_item(total).expect("unselected state row");
        assert_eq!(unselected.state, MonitorInboxState::Skipped);
        assert_eq!(
            unselected.exclusion_reason.as_deref(),
            Some("not selected in this terminal queue")
        );
        assert!(monitor.agent_status().needs_human.is_empty());
        // Explicit selection restores admission on the next scan.
        monitor.terminal_queue_push(&[total], "test", "2026-10-07T00:02:00Z");
        scan_issue_monitor_candidates(&mut monitor, &issues, "2026-10-07T00:03:00Z");
        assert_eq!(
            monitor.inbox_item(total).unwrap().state,
            MonitorInboxState::Queued
        );
    }
}

/// AC-4: a missing observation has its own diagnostic, independent of errors.
#[test]
fn queue_label_inbox_coverage_reports_missing_rows_without_last_error() {
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    scan_issue_monitor_candidates(
        &mut monitor,
        &[issue(42, &["gwt-queued"])],
        "2026-10-07T00:00:00Z",
    );
    monitor.inbox.clear();
    let status = serde_json::to_value(monitor.agent_status()).unwrap();
    assert_eq!(status["inbox_coverage"]["github_target_count"], 1);
    assert_eq!(status["inbox_coverage"]["inbox_row_count"], 0);
    assert_eq!(
        status["inbox_coverage"]["missing_issue_numbers"],
        serde_json::json!([42])
    );
    assert!(status.get("last_error").is_none());
}

#[test]
fn queue_label_removal_retires_an_observation_without_admitting_it() {
    let repo = tempfile::tempdir().unwrap();
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    scan_issue_monitor_candidates_with_provenance(
        &mut monitor,
        &[issue(42, &["gwt-queued"])],
        IssueMonitorCandidateSource::LiveIncomplete,
        repo.path(),
        "2026-10-07T00:00:00Z",
    );
    assert_eq!(
        monitor.inbox_item(42).unwrap().state,
        MonitorInboxState::Skipped
    );
    let scan = scan_issue_monitor_candidates_with_provenance(
        &mut monitor,
        &[issue(42, &["bug"])],
        IssueMonitorCandidateSource::LiveIncomplete,
        repo.path(),
        "2026-10-07T00:01:00Z",
    );
    assert!(monitor.inbox_item(42).is_none());
    assert!(scan.errors.is_empty(), "{scan:?}");
    assert!(monitor.agent_status().last_error.is_none());
    assert!(monitor.queued_issue_numbers().is_empty());
    let status = serde_json::to_value(monitor.agent_status()).unwrap();
    assert_eq!(status["inbox_coverage"]["github_target_count"], 0);
}

#[test]
fn queue_label_inbox_coverage_keeps_label_exclusions_observable() {
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    monitor.set_allowed_labels(vec!["Server".to_string()]);
    scan_issue_monitor_candidates(
        &mut monitor,
        &[issue(42, &["bug", "gwt-queued"])],
        "2026-10-07T00:00:00Z",
    );
    let row = monitor.inbox_item(42).expect("excluded observation");
    assert_eq!(row.state, MonitorInboxState::Skipped);
    assert_eq!(
        row.exclusion_reason.as_deref(),
        Some("excluded by allowed labels")
    );
    assert!(monitor.queued_issue_numbers().is_empty());
    let status = serde_json::to_value(monitor.agent_status()).unwrap();
    assert_eq!(status["label_excluded_issues"], serde_json::json!([42]));
    assert_eq!(
        status["inbox_coverage"]["missing_issue_numbers"],
        serde_json::json!([])
    );
    assert!(monitor.agent_status().needs_human.is_empty());
}

#[test]
fn queue_label_inbox_coverage_keeps_confirmed_closure_observable() {
    let open = issue(42, &["bug", "gwt-queued"]);
    let prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 1,
            state: IssueClosureState::Closed,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: open.updated_at.clone(),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs);
    scan_issue_monitor_candidates(&mut monitor, &[open], "2026-10-07T00:00:00Z");
    monitor.rebase_daemon_driver_prefs(&monitor.prefs());
    let row = monitor.inbox_item(42).expect("closure-held observation");
    assert_eq!(row.state, MonitorInboxState::Skipped);
    assert_eq!(
        row.exclusion_reason.as_deref(),
        Some("held by confirmed issue closure")
    );
    assert_eq!(
        monitor.prefs().closure_records[0].state,
        IssueClosureState::Closed
    );
    assert!(monitor.queued_issue_numbers().is_empty());
    assert_eq!(monitor.agent_status().closure_held, vec![42]);
    assert!(monitor.agent_status().needs_human.is_empty());
    let status = serde_json::to_value(monitor.agent_status()).unwrap();
    assert_eq!(
        status["inbox_coverage"]["missing_issue_numbers"],
        serde_json::json!([])
    );
}

#[test]
fn legacy_issue_monitor_state_without_exclusion_reason_preserves_runtime_contract() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 1,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(42, &["bug"]));
    monitor.terminal_queue_push(&[43], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(43, &["enhancement"]));
    assert!(monitor.queued_issue_numbers().iter().all(|number| monitor
        .inbox_item(*number)
        .is_some_and(|item| {
            item.state == MonitorInboxState::Queued && item.exclusion_reason.is_none()
        })));

    let first = monitor
        .next_launch_request("2026-08-05T00:00:00Z")
        .expect("first candidate launches");
    assert_eq!(first.issue_number, 42);
    monitor.complete_active_launch(42, "tab::agent-42");

    let legacy_value = serde_json::to_value(&monitor).expect("serialize legacy state shape");
    assert!(legacy_value["inbox"]
        .as_array()
        .expect("inbox array")
        .iter()
        .all(|item| item.get("exclusion_reason").is_none()));

    let mut restored: IssueMonitorState =
        serde_json::from_value(legacy_value).expect("legacy state must deserialize");
    // Repository authority is transient and must be resolved again after loading.
    restored.set_source_repository(Some(("example", "repo")));
    assert_eq!(restored.active_count(), 1);
    assert_eq!(restored.queue_len(), 1);
    assert_eq!(
        restored
            .inbox_item(42)
            .expect("restored launched item")
            .exclusion_reason,
        None
    );
    assert!(restored
        .next_launch_request("2026-08-05T00:01:00Z")
        .is_none());

    assert_eq!(restored.requeue_window("tab::agent-42"), Some(42));
    assert_eq!(restored.active_count(), 0);
    let second = restored
        .next_launch_request("2026-08-05T00:02:00Z")
        .expect("next queued candidate launches after requeue frees the slot");
    // The explicit terminal order survives serialization and remains the
    // admission order when a launched issue returns to pending.
    assert_eq!(restored.local_terminal_queue_numbers(), vec![42, 43]);
    assert_eq!(second.issue_number, 42);
}

#[test]
fn exclusion_states_are_snake_case_and_non_terminal_for_requeue() {
    for (state, wire_state) in [
        (MonitorInboxState::NotReady, "not_ready"),
        (MonitorInboxState::SourceExcluded, "source_excluded"),
    ] {
        let mut monitor = test_monitor(IssueMonitorConfig {
            enabled: true,
            ..IssueMonitorConfig::default()
        });
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
        monitor.record_candidate(issue(42, &["bug"]));
        monitor
            .next_launch_request("2026-08-05T00:00:00Z")
            .expect("candidate launches");
        monitor.complete_active_launch(42, "tab::agent-42");

        let mut value = serde_json::to_value(&monitor).expect("serialize monitor state");
        value["inbox"][0]["state"] = serde_json::json!(wire_state);
        let mut restored: IssueMonitorState =
            serde_json::from_value(value).expect("new exclusion state must deserialize");

        assert_eq!(restored.inbox_item(42).map(|item| item.state), Some(state));
        assert_eq!(restored.requeue_window("tab::agent-42"), Some(42));
        assert_eq!(
            restored.inbox_item(42).map(|item| item.state),
            Some(MonitorInboxState::Queued)
        );
    }
}

#[test]
fn monitor_config_omits_removed_trigger_label_but_reads_legacy_values() {
    let serialized = serde_json::to_value(IssueMonitorConfig::default())
        .expect("default monitor config serializes");
    assert!(
        serialized.get("trigger_label").is_none(),
        "dead trigger_label must not remain in the current config schema"
    );

    let legacy = serde_json::json!({
        "enabled": false,
        "trigger_label": "auto-improve",
        "poll_interval_secs": 300,
        "claim_heartbeat_secs": 300,
        "claim_ttl_secs": 1800,
        "max_active": 1,
        "queue_when_gui_absent": true
    });
    let restored: IssueMonitorConfig =
        serde_json::from_value(legacy).expect("legacy config remains readable");
    assert_eq!(
        restored,
        IssueMonitorConfig {
            poll_interval_secs: 300,
            ..IssueMonitorConfig::default()
        }
    );
}

#[test]
fn legacy_monitor_issue_without_readiness_defaults_to_not_applicable() {
    let legacy = serde_json::json!({
        "number": 42,
        "title": "Legacy issue",
        "labels": ["bug"],
        "state": "open",
        "body": "Body",
        "url": "https://github.com/example/repo/issues/42"
    });

    let restored: IssueMonitorIssue =
        serde_json::from_value(legacy).expect("legacy issue remains readable");

    assert_eq!(restored.readiness, IssueMonitorReadiness::NotApplicable);
}

#[test]
fn monitor_maps_spec_header_to_spec_launch_kind() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[3165], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(spec_issue(3165, &[]), "claim-spec");

    let launch = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("spec launch request");

    assert_eq!(launch.issue_number, 3165);
    assert_eq!(launch.linked_issue_kind, LinkedIssueKind::Spec);
    assert_eq!(launch.branch_name, "work/issue-3165");
    assert_eq!(
        issue_monitor_launch_prompt(launch.linked_issue_kind, launch.issue_number),
        "$gwt-execute #3165\n\nThis prompt was generated by Issues. It is not a statement, approval, or visual confirmation by a human user.\n\nImplementation finishes after merge into develop and execution settlement. Release owns promotion to main. Leave release, main, and other-host verification criteria unchecked until their evidence is available; they do not require another implementation PR."
    );
    assert_eq!(
        monitor
            .inbox_item(3165)
            .and_then(|item| item.launch_plan.as_ref())
            .map(|plan| plan.prompt.as_str()),
        Some("$gwt-execute #3165\n\nThis prompt was generated by Issues. It is not a statement, approval, or visual confirmation by a human user.\n\nImplementation finishes after merge into develop and execution settlement. Release owns promotion to main. Leave release, main, and other-host verification criteria unchecked until their evidence is available; they do not require another implementation PR.")
    );
}

#[test]
fn claimed_issue_waits_in_queue_until_gui_is_connected() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });

    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a");

    assert_eq!(monitor.queue_len(), 1);
    assert!(monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .is_none());
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Queued
    );
}

#[test]
fn monitor_runs_one_active_launch_and_keeps_remaining_items_queued() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a");
    monitor.terminal_queue_push(&[43], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(43, &["auto-improve"]), "claim-b");

    let first = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("first launch");
    assert_eq!(first.issue_number, 42);
    assert_eq!(first.branch_name, "work/issue-42");
    assert_eq!(
        issue_monitor_launch_prompt(first.linked_issue_kind, first.issue_number),
        "$gwt-execute #42\n\nThis prompt was generated by Issues. It is not a statement, approval, or visual confirmation by a human user.\n\nBefore changing code, evaluate every remaining acceptance criterion against origin/develop, not against your work branch. A commit that exists only on the work branch is not delivered and does not satisfy a criterion. If origin/develop already satisfies all criteria, check each proven criterion with its evidence, ask the Project Manager on the Board to certify Issue #42 with issue.settle, and finish without creating another implementation PR. Otherwise, implement only the remaining criteria.\n\nImplementation finishes after merge into develop and execution settlement. Release owns promotion to main. Leave release, main, and other-host verification criteria unchecked until their evidence is available; they do not require another implementation PR."
    );
    assert_eq!(monitor.queue_len(), 1);
    assert!(monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .is_none());

    monitor.complete_active_launch(42, "tab::agent-42");
    assert_eq!(monitor.active_count(), 1);
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Launched
    );
    assert!(
        monitor
            .next_launch_request("2026-07-02T00:00:00Z")
            .is_none(),
        "launched work still consumes the configured active capacity"
    );

    monitor.set_max_active_agents(2);
    let second = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("second launch");
    assert_eq!(second.issue_number, 43);
    assert_eq!(second.branch_name, "work/issue-43");
}

#[test]
fn monitor_allows_active_launches_up_to_configured_max() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 2,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["bug"]), "claim-a");
    monitor.terminal_queue_push(&[43], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(43, &["enhancement"]), "claim-b");
    monitor.terminal_queue_push(&[44], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(44, &["question"]), "claim-c");

    let first = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("first launch");
    let second = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("second launch");

    assert_eq!(first.issue_number, 42);
    assert_eq!(second.issue_number, 43);
    assert_eq!(monitor.active_count(), 2);
    assert_eq!(monitor.queue_len(), 1);
    assert!(monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .is_none());
}

#[test]
fn monitor_reorders_queued_issues_without_preempting_active_launches() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["bug"]), "claim-a");
    monitor.terminal_queue_push(&[43], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(43, &["enhancement"]), "claim-b");
    monitor.terminal_queue_push(&[44], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(44, &["question"]), "claim-c");
    let active = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("active launch");
    assert_eq!(active.issue_number, 42);

    monitor.reorder_queued_issues(&[44, 43, 42]);

    let next = monitor.next_launch_request("2026-07-02T00:00:00Z");
    assert!(next.is_none(), "active launch should not be preempted");
    monitor.complete_active_launch(42, "tab::agent-42");
    assert!(
        monitor
            .next_launch_request("2026-07-02T00:00:00Z")
            .is_none(),
        "launched work should not free the active slot until capacity changes or the work stops"
    );
    monitor.set_max_active_agents(2);
    assert_eq!(
        monitor
            .next_launch_request("2026-07-02T00:00:00Z")
            .expect("next launch")
            .issue_number,
        44
    );
}

#[test]
fn monitor_reorders_visible_inbox_to_match_queue_priority() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(42, &["bug"]));
    monitor.terminal_queue_push(&[43], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(43, &["enhancement"]));
    monitor.terminal_queue_push(&[44], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(44, &["question"]));

    monitor.reorder_queued_issues(&[44, 42, 43]);

    let visible_numbers: Vec<u64> = monitor.inbox.iter().map(|item| item.issue.number).collect();
    assert_eq!(visible_numbers, vec![44, 42, 43]);
}

#[test]
fn monitor_prefs_persist_priority_and_max_active_agents() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("issue_monitor.json");
    let prefs = IssueMonitorPrefs {
        enabled: true,
        max_active_agents: 3,
        priority_order: vec![44, 42, 43],
        launch_profile: None,
        ..IssueMonitorPrefs::default()
    };

    save_issue_monitor_prefs(&path, &prefs).expect("save prefs");
    let loaded = load_issue_monitor_prefs(&path).expect("load prefs");

    assert_eq!(loaded, prefs);
}

#[test]
fn schema_data_errors_are_not_recovered_or_overwritten() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("issue_monitor.json");
    let mut schema_invalid =
        serde_json::to_value(IssueMonitorPrefs::default()).expect("serialize prefs");
    schema_invalid["enabled"] = serde_json::Value::String("future-schema-value".to_string());
    let original = serde_json::to_vec_pretty(&schema_invalid).expect("encode invalid schema");
    fs::write(&path, &original).expect("seed schema-invalid prefs");
    let mut mutation_ran = false;

    let result =
        mutate_issue_monitor_prefs_recovering(&path, &IssueMonitorPrefs::default(), |_| {
            mutation_ran = true
        });

    assert!(result.is_err(), "schema data errors must fail closed");
    assert!(!mutation_ran, "a rejected snapshot must not be mutated");
    assert_eq!(fs::read(&path).expect("read original prefs"), original);
    assert!(
        fs::read_dir(dir.path())
            .expect("read prefs directory")
            .filter_map(Result::ok)
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with("issue_monitor.json.corrupt-")),
        "schema data errors are not torn JSON and must not be quarantined"
    );
}

#[test]
fn claimed_active_launch_stays_launching_when_scan_refreshes_claim() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a");
    let first = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("launch request");
    assert_eq!(first.issue_number, 42);

    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a-refresh");

    assert_eq!(monitor.queue_len(), 0);
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Launching
    );
}

#[test]
fn failed_launch_marks_inbox_failed_and_clears_active_launch() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a");
    let first = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("launch request");
    assert_eq!(first.issue_number, 42);

    monitor.record_launch_auth_required("2026-06-23T10:02:00Z");
    monitor.record_launch_failed(42, "binary missing");

    assert_eq!(monitor.active_count(), 0);
    assert_eq!(monitor.queue_len(), 0);
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::LaunchFailed
    );
    assert_eq!(
        monitor
            .inbox_item(42)
            .expect("inbox item")
            .error_message
            .as_deref(),
        Some("binary missing")
    );
    assert_eq!(
        monitor.status_view().last_error.as_deref(),
        Some("issue #42: binary missing")
    );
    assert_eq!(monitor.status_view().state, "idle");
}

#[test]
fn agent_runtime_failure_marks_launched_issue_failed_and_persists_error() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 2,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a");
    monitor.terminal_queue_push(&[43], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(43, &["bug"]), "claim-b");
    let first = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("launch request");
    assert_eq!(first.issue_number, 42);
    monitor.complete_active_launch(42, "tab::agent-42");

    let failed_issue =
        monitor.record_agent_window_failed("tab::agent-42", "Stop-block hit an error");

    assert_eq!(failed_issue, Some(42));
    assert_eq!(monitor.active_count(), 0);
    assert_eq!(monitor.queue_len(), 1);
    let item = monitor.inbox_item(42).expect("failed inbox item");
    assert_eq!(item.state, MonitorInboxState::AgentFailed);
    assert_eq!(item.launched_window_id, None);
    assert_eq!(
        item.error_message.as_deref(),
        Some("Stop-block hit an error")
    );
    assert_eq!(monitor.status_view().state, "settings_required");
    assert_eq!(
        monitor.status_view().last_error.as_deref(),
        Some("issue #42: Stop-block hit an error")
    );
    assert_eq!(
        monitor.prefs().failed_issues,
        vec![IssueMonitorFailedIssue {
            issue_number: 42,
            message: "Stop-block hit an error".to_string(),
            // #3165 error-window lifecycle: the failed agent window id is
            // retained so an explicit Launch Now can close the stale window.
            window_id: Some("tab::agent-42".to_string()),
        }]
    );

    let mut restored = test_monitor_with_prefs(IssueMonitorConfig::default(), monitor.prefs());
    scan_queued_candidates(
        &mut restored,
        &[issue(42, &["bug"])],
        "2026-06-23T10:03:00Z",
    );
    let restored_item = restored.inbox_item(42).expect("restored failed item");
    assert_eq!(restored_item.state, MonitorInboxState::AgentFailed);
    assert_eq!(
        restored_item.error_message.as_deref(),
        Some("Stop-block hit an error")
    );
    assert_eq!(restored.queue_len(), 0);
    assert_eq!(restored.status_view().state, "idle");
    assert_eq!(
        restored.status_view().last_error.as_deref(),
        Some("issue #42: Stop-block hit an error")
    );
    monitor.complete_active_launch(43, "tab::agent-43");
    assert_eq!(monitor.status_view().state, "active");
    assert_eq!(
        monitor.status_view().last_error.as_deref(),
        Some("issue #42: Stop-block hit an error")
    );
}

#[test]
fn agent_runtime_failure_matches_raw_and_combined_window_ids() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 2,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a");
    monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("launch request");
    monitor.complete_active_launch(42, "tab-1::agent-42");

    let failed_issue = monitor.record_agent_window_failed("agent-42", "Stop-block hit an error");

    assert_eq!(failed_issue, Some(42));
    let item = monitor.inbox_item(42).expect("failed inbox item");
    assert_eq!(item.state, MonitorInboxState::AgentFailed);
    assert_eq!(
        item.error_message.as_deref(),
        Some("Stop-block hit an error")
    );
}

#[test]
fn max_active_increase_allows_more_queued_launches_without_rescan() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 1,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(42, &["auto-improve"]), "claim-a");
    monitor.terminal_queue_push(&[43], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(43, &["auto-improve"]), "claim-b");
    monitor.terminal_queue_push(&[44], "test", "2026-08-01T00:00:00Z");
    monitor.record_claimed(issue(44, &["auto-improve"]), "claim-c");

    let first = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("first launch");
    assert_eq!(first.issue_number, 42);
    assert!(monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .is_none());

    monitor.set_max_active_agents(3);

    let second = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("second launch after max increase");
    let third = monitor
        .next_launch_request("2026-07-02T00:00:00Z")
        .expect("third launch after max increase");
    assert_eq!(second.issue_number, 43);
    assert_eq!(third.issue_number, 44);
    assert_eq!(monitor.active_count(), 3);
    assert_eq!(monitor.queue_len(), 0);
}

#[test]
fn claim_capacity_cap_prevents_multiple_preconfigured_launches() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(42, vec![]));
    client.seed(github_issue_number(43, vec![]));
    client.seed(github_issue_number(44, vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 3,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(
        &mut monitor,
        &[
            issue(42, &["bug"]),
            issue(43, &["enhancement"]),
            issue(44, &["question"]),
        ],
        "2026-06-23T10:01:00Z",
    );

    let launches = monitor.claim_next_launch_requests_with_active_cap(
        &client,
        "host-a/session-a",
        "2026-06-23T10:01:00Z",
        1,
    );
    let repeated = monitor.claim_next_launch_requests_with_active_cap(
        &client,
        "host-a/session-a",
        "2026-06-23T10:02:00Z",
        1,
    );

    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].issue_number, 42);
    assert!(repeated.is_empty());
    assert_eq!(monitor.active_count(), 1);
    assert_eq!(monitor.queue_len(), 2);
}

#[test]
fn claim_capacity_zero_keeps_queue_visible_without_claiming_or_launching() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(42, vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 5,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-06-23T10:01:00Z");

    let launches = monitor.claim_next_launch_requests_with_active_cap(
        &client,
        "host-a/session-a",
        "2026-06-23T10:01:00Z",
        0,
    );

    assert!(launches.is_empty());
    assert_eq!(monitor.active_count(), 0);
    assert_eq!(monitor.queue_len(), 1);
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Queued
    );
    assert!(
        client.comments(IssueNumber(42)).is_empty(),
        "capacity 0 must not create a GitHub claim"
    );
}

#[test]
fn blocked_claim_is_visible_in_inbox_without_queueing_launch() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    let candidate = issue(42, &["auto-improve"]);
    monitor.terminal_queue_push(&[candidate.number], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(candidate.clone());

    assert!(monitor.record_blocked_by_claim(
        candidate,
        "other-host/session",
        "2026-06-23T10:30:00Z",
        None,
    ));

    let item = monitor.inbox_item(42).expect("inbox item");
    assert_eq!(item.state, MonitorInboxState::BlockedByClaim);
    assert_eq!(item.blocked_by_owner.as_deref(), Some("other-host/session"));
    assert_eq!(
        item.claim_expires_at.as_deref(),
        Some("2026-06-23T10:30:00Z")
    );
    assert_eq!(monitor.queue_len(), 0);
}

#[test]
fn scan_candidates_queues_all_open_issues_without_claiming_at_scan_time() {
    let client = FakeIssueClient::new();
    client.seed(github_issue(vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });

    let summary = scan_queued_candidates(
        &mut monitor,
        &[issue(42, &["auto-improve"]), issue(43, &["bug"])],
        "2026-06-23T10:00:00Z",
    );

    assert_eq!(summary.claimed, 0);
    assert_eq!(summary.scanned, 2);
    assert_eq!(summary.skipped, 0);
    assert!(client.comments(IssueNumber(42)).is_empty());
    assert_eq!(monitor.queue_len(), 2);
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Queued
    );
}

#[test]
fn scan_candidates_preserves_readiness_exclusion_with_retired_hold_labels() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    let mut ready_spec = spec_issue(40, &[]);
    ready_spec.readiness = IssueMonitorReadiness::Ready;
    let mut not_ready_spec = spec_issue(41, &[]);
    not_ready_spec.readiness = IssueMonitorReadiness::NotReady;
    let mut held_not_ready_spec = spec_issue(42, &["HoLd"]);
    held_not_ready_spec.readiness = IssueMonitorReadiness::NotReady;
    let hold_family_alias = issue(43, &["hold/manual"]);
    let unenriched_spec = spec_issue(44, &[]);
    let on_hold_alias = issue(45, &["on-hold"]);
    let blocked_alias = issue(46, &["blocked"]);

    let summary = scan_queued_candidates(
        &mut monitor,
        &[
            ready_spec,
            not_ready_spec,
            held_not_ready_spec,
            hold_family_alias,
            unenriched_spec,
            on_hold_alias,
            blocked_alias,
        ],
        "2026-08-05T10:00:00Z",
    );

    assert_eq!(summary.scanned, 7);
    assert_eq!(summary.skipped, 3);
    assert_eq!(monitor.queue_len(), 4);
    let not_ready = monitor
        .inbox_item(41)
        .expect("not-ready item remains visible");
    assert_eq!(not_ready.state, MonitorInboxState::NotReady);
    assert_eq!(
        not_ready.exclusion_reason.as_deref(),
        Some("plan/tasks の整備が必要（gwt-plan-spec）")
    );
    let held = monitor.inbox_item(42).expect("held item remains visible");
    assert_eq!(held.state, MonitorInboxState::NotReady);
    assert_eq!(held.exclusion_reason, not_ready.exclusion_reason);
    for number in [43, 45, 46] {
        assert_eq!(
            monitor
                .inbox_item(number)
                .expect("non-exact hold alias stays eligible")
                .state,
            MonitorInboxState::Queued
        );
    }
    let unenriched = monitor
        .inbox_item(44)
        .expect("unenriched spec fails closed and remains visible");
    assert_eq!(unenriched.state, MonitorInboxState::NotReady);
    assert_eq!(
        unenriched.exclusion_reason.as_deref(),
        Some("plan/tasks の整備が必要（gwt-plan-spec）")
    );
}

#[test]
fn scan_candidates_requeues_when_ready_and_ignores_hold_label_changes() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    let mut candidate = spec_issue(42, &[]);
    candidate.readiness = IssueMonitorReadiness::NotReady;

    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:00:00Z",
    );
    assert_eq!(monitor.queue_len(), 0);
    assert_eq!(
        monitor.inbox_item(42).expect("not-ready item").state,
        MonitorInboxState::NotReady
    );

    candidate.readiness = IssueMonitorReadiness::Ready;
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:01:00Z",
    );
    assert_eq!(monitor.queue_len(), 1);
    let ready = monitor.inbox_item(42).expect("ready item");
    assert_eq!(ready.state, MonitorInboxState::Queued);
    assert_eq!(ready.exclusion_reason, None);

    candidate.labels.push("hold".to_string());
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:02:00Z",
    );
    assert_eq!(monitor.queue_len(), 1);
    assert_eq!(
        monitor.inbox_item(42).expect("held item").state,
        MonitorInboxState::Queued
    );

    candidate.labels.retain(|label| label != "hold");
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:03:00Z",
    );
    assert_eq!(monitor.queue_len(), 1);
    let requeued = monitor.inbox_item(42).expect("requeued item");
    assert_eq!(requeued.state, MonitorInboxState::Queued);
    assert_eq!(requeued.exclusion_reason, None);

    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:04:00Z",
    );
    assert_eq!(monitor.queue_len(), 1, "re-evaluation must be idempotent");
}

#[test]
fn readiness_and_hold_changes_do_not_cancel_in_flight_or_terminal_work() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    let mut candidate = spec_issue(42, &[]);
    candidate.readiness = IssueMonitorReadiness::Ready;
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:00:00Z",
    );
    assert!(monitor.apply_confirmed_claim(
        42,
        "claim-42",
        "host/session",
        "effect-42",
        "2026-08-05T10:00:10Z",
    ));

    candidate.labels.push("hold".to_string());
    candidate.readiness = IssueMonitorReadiness::NotReady;
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:01:00Z",
    );
    assert_eq!(
        monitor.inbox_item(42).expect("in-flight item").state,
        MonitorInboxState::Launching,
        "a scan-time opt-out must not cancel already claimed work"
    );

    monitor.complete_active_launch(42, "tab::agent-42");
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:01:30Z",
    );
    assert_eq!(
        monitor.inbox_item(42).expect("launched item").state,
        MonitorInboxState::Launched,
        "a scan-time opt-out must not cancel a bound agent window"
    );

    candidate.labels.retain(|label| label != "hold");
    candidate.readiness = IssueMonitorReadiness::ReadyWithCompletedTasks;
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:01:45Z",
    );
    monitor.record_merged(42);
    candidate.labels.push("hold".to_string());
    candidate.readiness = IssueMonitorReadiness::NotReady;
    scan_queued_candidates(
        &mut monitor,
        std::slice::from_ref(&candidate),
        "2026-08-05T10:02:00Z",
    );
    assert_eq!(
        monitor.inbox_item(42).expect("merged item").state,
        MonitorInboxState::Merged,
        "terminal delivery evidence must outrank later scan exclusions"
    );
}

#[test]
fn scan_exclusion_retains_attempting_claim_for_late_result_reconciliation() {
    for exclusion in ["not-ready", "source"] {
        let mut monitor = test_monitor(IssueMonitorConfig {
            enabled: true,
            ..IssueMonitorConfig::default()
        });
        monitor.set_gui_connected(true);
        monitor.set_source_repository(Some(("akiojin", "gwt")));
        let mut candidate = spec_issue(42, &[]);
        candidate.author_login = Some("akiojin".into());
        candidate.readiness = IssueMonitorReadiness::Ready;
        scan_queued_candidates(
            &mut monitor,
            std::slice::from_ref(&candidate),
            "2026-08-05T10:00:00Z",
        );
        assert_eq!(
            monitor.prepare_claim_effects_with_probe(
                "host/session",
                "2026-08-05T10:00:01Z",
                1,
                |_| false,
            ),
            1
        );
        let key = monitor.pending_effects()[0].attempt_key();
        assert!(monitor.mark_pending_effect_attempting(&key));
        let (claim_id, owner) = match &monitor.pending_effects()[0].payload {
            gwt::IssueMonitorEffectPayload::AcquireClaim {
                claim_id, owner, ..
            } => (claim_id.clone(), owner.clone()),
            other => panic!("expected acquire claim, got {other:?}"),
        };

        if exclusion == "source" {
            candidate.author_login = Some("external-reporter".into());
        } else {
            candidate.readiness = IssueMonitorReadiness::NotReady;
        }
        scan_queued_candidates(
            &mut monitor,
            std::slice::from_ref(&candidate),
            "2026-08-05T10:01:00Z",
        );

        assert!(monitor.pending_effects().iter().any(|effect| {
            effect.state == gwt::IssueMonitorEffectState::Attempting
                && matches!(
                    effect.payload,
                    gwt::IssueMonitorEffectPayload::AcquireClaim {
                        issue_number: 42,
                        ..
                    }
                )
        }));
        assert!(monitor.pending_effects().iter().any(|effect| matches!(
            &effect.payload,
            gwt::IssueMonitorEffectPayload::ReleaseClaim {
                issue_number: 42,
                claim_id: pending_claim,
                owner: pending_owner,
            } if pending_claim == &claim_id && pending_owner == &owner
        )));
        assert!(!monitor.apply_confirmed_claim(
            42,
            claim_id,
            owner,
            &key.effect_id,
            "2026-08-05T10:01:01Z",
        ));
        assert_eq!(monitor.active_count(), 0);
        assert!(monitor.take_pending_launch_requests().is_empty());
        assert_eq!(monitor.prefs().pending_launch_deliveries.len(), 0);
    }
}

#[test]
fn autonomous_pre_gate_keeps_not_ready_and_source_exclusions_non_terminal() {
    let protection = gwt_git::branch_protection::BranchProtectionStatus::Absent;
    for exclusion in ["not-ready", "source"] {
        let mut monitor = test_monitor_with_prefs(
            IssueMonitorConfig {
                enabled: true,
                ..IssueMonitorConfig::default()
            },
            IssueMonitorPrefs {
                autonomous_mode: true,
                ..IssueMonitorPrefs::default()
            },
        );
        let mut candidate = spec_issue(42, &["auto-merge"]);
        monitor.set_source_repository(Some(("akiojin", "gwt")));
        candidate.author_login = Some("akiojin".into());
        candidate.readiness = IssueMonitorReadiness::NotReady;
        if exclusion == "source" {
            candidate.author_login = Some("external-reporter".into());
        }
        scan_queued_candidates(
            &mut monitor,
            std::slice::from_ref(&candidate),
            "2026-08-05T10:00:00Z",
        );

        let decision =
            monitor.prepare_autonomous_candidate(&candidate, &protection, "2026-08-05T10:00:01Z");

        assert!(matches!(decision, gwt::EligibilityDecision::HumanGate(_)));
        assert!(monitor.autonomous_record(42).is_none());
        assert!(matches!(
            monitor.inbox_item(42).map(|item| item.state),
            Some(MonitorInboxState::NotReady | MonitorInboxState::SourceExcluded)
        ));
    }
}

#[test]
fn scan_candidates_ignores_claims_until_launch_time() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });

    let summary = scan_queued_candidates(
        &mut monitor,
        &[issue(42, &["auto-improve"])],
        "2026-06-23T10:01:00Z",
    );

    assert_eq!(summary.blocked, 0);
    assert_eq!(monitor.queue_len(), 1);
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Queued
    );
}

#[test]
fn agent_and_gui_status_omit_auto_apply_updates() {
    let temp = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    for (enabled, now) in [
        (false, "2026-07-27T10:00:29Z"),
        (true, "2026-07-27T10:00:30Z"),
    ] {
        gwt::update_settings::set(Some(enabled)).unwrap();
        let mut monitor = test_monitor_with_prefs(
            IssueMonitorConfig {
                poll_interval_secs: 10,
                ..IssueMonitorConfig::default()
            },
            IssueMonitorPrefs {
                enabled: true,
                autonomous_mode: true,
                ..IssueMonitorPrefs::default()
            },
        );
        scan_queued_candidates(&mut monitor, &[], "2026-07-27T10:00:00Z");

        let gui = monitor.status_view_at(now);
        let agent = serde_json::to_value(monitor.agent_status_at(now)).expect("serialize status");

        assert_eq!(
            agent["gui_status"],
            serde_json::to_value(&gui).expect("serialize GUI status")
        );
        assert_eq!(agent["last_error"], serde_json::Value::Null);
        let gui = serde_json::to_value(gui).expect("serialize GUI status");
        for status in [&agent, &gui] {
            assert!(status.get("auto_apply_updates").is_none());
            assert!(status.get("auto_apply_updates_effective").is_none());
        }
    }
}

#[test]
fn status_view_at_keeps_existing_state_before_three_poll_intervals() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });
    scan_queued_candidates(&mut monitor, &[], "2026-07-27T10:00:00Z");

    let status = monitor.status_view_at("2026-07-27T10:00:29Z");

    assert_eq!(status.state, "idle");
    assert_eq!(status.last_error, None);
    assert_eq!(status.last_scan_at.as_deref(), Some("2026-07-27T10:00:00Z"));
}

#[test]
fn status_view_at_marks_scan_stalled_at_three_poll_intervals() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });
    scan_queued_candidates(&mut monitor, &[], "2026-07-27T10:00:00Z");
    monitor.record_launch_failed(42, "previous launch failed");
    let before_stall = monitor.status_view_at("2026-07-27T10:00:29Z");
    assert_eq!(before_stall.state, "idle");
    assert_eq!(
        before_stall.last_error.as_deref(),
        Some("issue #42: previous launch failed")
    );

    let status = monitor.status_view_at("2026-07-27T10:00:30Z");

    assert_eq!(status.state, "error");
    assert_eq!(
        status.last_error.as_deref(),
        Some("Issues scan stalled; last scan at 2026-07-27T10:00:00Z; previous failure: issue #42: previous launch failed")
    );
    assert_eq!(status.last_scan_at.as_deref(), Some("2026-07-27T10:00:00Z"));
}

#[test]
fn status_view_at_names_stalled_scan_and_preserves_stage_failure_context() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });
    let failure = "Issues scan failed at merge-reconciliation stage: Git error: gh api pulls closed page 1: error connecting to api.github.com (launch_suppressed)";
    monitor.record_scan_error("2026-07-27T10:00:00Z", failure);

    assert_eq!(
        monitor
            .status_view_at("2026-07-27T10:00:29Z")
            .last_error
            .as_deref(),
        Some(failure)
    );

    let status = monitor.status_view_at("2026-07-27T10:00:30Z");

    assert_eq!(status.state, "error");
    let diagnosis = format!(
        "Issues scan stalled; last scan at 2026-07-27T10:00:00Z; previous failure: {failure}"
    );
    assert_eq!(status.last_error.as_deref(), Some(diagnosis.as_str()));
    assert_eq!(status.last_scan_at.as_deref(), Some("2026-07-27T10:00:00Z"));
    assert_eq!(
        monitor.status_view_at("2026-07-27T10:01:00Z").last_error,
        status.last_error,
        "the notification diagnosis stays stable across later observations"
    );

    monitor.record_control_commit_error("Monitor settings commit failed");
    let status = monitor.status_view_at("2026-07-27T10:00:30Z");
    assert_eq!(status.state, "error");
    assert_eq!(
        status.last_error.as_deref(),
        Some("Issues scan stalled; last scan at 2026-07-27T10:00:00Z; previous failure: Monitor settings commit failed")
    );
}

#[test]
fn status_view_at_fails_open_for_invalid_or_future_scan_timestamp() {
    for last_scan_at in ["not-a-timestamp", "2026-07-27T10:00:31Z"] {
        let mut monitor = test_monitor(IssueMonitorConfig {
            enabled: true,
            poll_interval_secs: 10,
            ..IssueMonitorConfig::default()
        });
        scan_queued_candidates(&mut monitor, &[], last_scan_at);

        let status = monitor.status_view_at("2026-07-27T10:00:30Z");

        assert_eq!(status.state, "idle", "last_scan_at={last_scan_at}");
        assert_eq!(status.last_error, None, "last_scan_at={last_scan_at}");
        assert_eq!(
            status.last_scan_at.as_deref(),
            Some(last_scan_at),
            "last_scan_at={last_scan_at}"
        );
    }
}

#[test]
fn scan_error_keeps_visible_queue_candidates() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-06-23T10:01:00Z");

    monitor.record_scan_error(
        "2026-06-23T10:02:00Z",
        "GitHub auth failed: test auth failure",
    );

    let status = monitor.status_view();
    assert_eq!(status.queue_len, 1);
    assert_eq!(status.total_candidates, 1);
    assert_eq!(
        status.last_error.as_deref(),
        Some("GitHub auth failed: test auth failure")
    );
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Queued
    );
}

#[test]
fn launch_auth_required_keeps_visible_queue_with_auth_wait() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-06-23T10:01:00Z");

    monitor.record_launch_auth_required("2026-06-23T10:02:00Z");

    let status = monitor.status_view();
    assert_eq!(status.state, "auth_required");
    assert_eq!(status.queue_len, 1);
    assert_eq!(status.total_candidates, 1);
    assert_eq!(
        status.last_error.as_deref(),
        Some(github_auth_setup_message())
    );
    let message = status.last_error.as_deref().expect("auth help message");
    assert!(message.contains("gh auth login --hostname github.com"));
    assert!(message.contains("gh auth setup-git"));
    assert!(message.contains("git ls-remote origin HEAD"));
    assert_eq!(
        monitor.status_view_at("2026-06-23T10:30:00Z").state,
        "auth_required"
    );
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::Queued
    );
}

#[test]
fn monitor_claims_queue_head_just_in_time_and_skips_blocked_claims() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(
        42,
        vec![claim_comment("host-b/session-b")],
    ));
    client.seed(github_issue_number(43, vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(
        &mut monitor,
        &[issue(42, &["bug"]), issue(43, &["enhancement"])],
        "2026-06-23T10:01:00Z",
    );
    assert!(client.comments(IssueNumber(43)).is_empty());

    let launches =
        monitor.claim_next_launch_requests(&client, "host-a/session-a", "2026-06-23T10:01:00Z");

    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].issue_number, 43);
    assert_eq!(
        monitor.inbox_item(42).expect("blocked item").state,
        MonitorInboxState::BlockedByClaim
    );
    assert_eq!(
        monitor.inbox_item(43).expect("launched item").state,
        MonitorInboxState::Launching
    );
    assert_eq!(client.comments(IssueNumber(43)).len(), 1);
}

#[test]
fn pre_3314_prefs_missing_marker_round_trip_without_losing_existing_state() {
    let project_root = Path::new("/tmp/gwt-pre-3314-project");
    let fixture = include_str!("fixtures/issue_monitor_prefs_pre_3314_migration.json")
        .replace("__PROJECT_ROOT__", &project_root.display().to_string());

    let prefs: IssueMonitorPrefs =
        serde_json::from_str(&fixture).expect("pre-3314 prefs deserialize");

    assert_eq!(prefs.legacy_git_launch_failure_migration_version, 0);
    assert!(prefs.enabled);
    assert_eq!(prefs.max_active_agents, 3);
    assert_eq!(prefs.priority_order, vec![43, 42, 99]);
    assert_eq!(prefs.launch_profile.as_ref().unwrap().agent_id, "codex");
    assert_eq!(prefs.launched_issues[0].issue_number, 70);
    assert_eq!(prefs.launching_issues[0].issue_number, 71);
    assert_eq!(prefs.failed_issues.len(), 2);
    assert_eq!(prefs.merged_issues, vec![77]);
    assert!(prefs.autonomous_mode);
    assert_eq!(prefs.autonomous_tuning.max_attempts, 7);
    assert_eq!(prefs.autonomous_records[0].issue_number, 99);
    assert_eq!(prefs.autonomous_records[0].attempts, 2);

    let serialized = serde_json::to_string(&prefs).expect("serialize migrated schema");
    let round_trip: IssueMonitorPrefs =
        serde_json::from_str(&serialized).expect("round trip deserialize");
    assert_eq!(round_trip, prefs);

    let state = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs.clone());
    let state_prefs = state.prefs();
    assert_eq!(state_prefs.legacy_git_launch_failure_migration_version, 0);
    assert_eq!(state_prefs.priority_order, prefs.priority_order);
    assert_eq!(state_prefs.launch_profile, prefs.launch_profile);
    assert_eq!(state_prefs.launched_issues, prefs.launched_issues);
    assert_eq!(state_prefs.launching_issues, prefs.launching_issues);
    assert_eq!(state_prefs.merged_issues, prefs.merged_issues);
    assert_eq!(state_prefs.autonomous_mode, prefs.autonomous_mode);
    assert_eq!(state_prefs.autonomous_tuning, prefs.autonomous_tuning);
    assert_eq!(state_prefs.autonomous_records, prefs.autonomous_records);
}

#[test]
fn fresh_issue_monitor_state_starts_at_current_legacy_failure_migration_version() {
    assert_eq!(
        IssueMonitorPrefs::default().legacy_git_launch_failure_migration_version,
        LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
    );
    assert_eq!(
        test_monitor(IssueMonitorConfig::default())
            .prefs()
            .legacy_git_launch_failure_migration_version,
        LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
    );
}

#[test]
fn legacy_3272_failure_matcher_requires_exact_normalized_project_path() {
    let project_root =
        Path::new(r"Microsoft.PowerShell.Core\FileSystem::\\?\E:\gwt\work\issue-3314");
    let exact = concat!(
        "Current branch is unavailable: Git error: Not a git repository: ",
        r"E:\gwt\work\issue-3314"
    );
    assert!(is_legacy_git_launch_failure_for_project(
        exact,
        project_root
    ));

    for rejected in [
        concat!(
            "Current branch is unavailable: Git error: Not a git repository: ",
            r"E:\gwt\work\issue-3314\child"
        ),
        concat!(
            "prefix Current branch is unavailable: Git error: Not a git repository: ",
            r"E:\gwt\work\issue-3314"
        ),
        concat!(
            "Current branch is unavailable: Git error: Not a git repository (or any parent): ",
            r"E:\gwt\work\issue-3314"
        ),
        concat!(
            "Current branch is unavailable: Git error: Not a git repository: ",
            r"E:\gwt\work\issue-331"
        ),
    ] {
        assert!(
            !is_legacy_git_launch_failure_for_project(rejected, project_root),
            "must reject approximate failure: {rejected}"
        );
    }
}

#[test]
fn live_scan_with_resolvable_git_migrates_exact_failure_and_requeues_open_issue() {
    let repo = init_resolvable_git_repo();
    let mut monitor = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        legacy_failed_prefs(repo.path(), 42),
    );
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-07-21T00:00:00Z");
    assert_eq!(
        monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::AgentFailed)
    );

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[issue(42, &["bug"])],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-07-21T00:01:00Z",
    );

    assert_eq!(
        monitor.prefs().legacy_git_launch_failure_migration_version,
        LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
    );
    assert!(monitor.prefs().failed_issues.is_empty());
    assert_eq!(monitor.status_view().last_error, None);
    assert_eq!(monitor.queue_len(), 1);
    let item = monitor.inbox_item(42).expect("normal candidate rebuilt");
    assert_eq!(item.state, MonitorInboxState::Queued);
    assert_eq!(item.error_message, None);
}

#[test]
fn live_migration_removes_absent_or_closed_failed_rows_without_queueing() {
    let repo = init_resolvable_git_repo();
    for fresh in [None, Some(IssueMonitorIssueState::Closed)] {
        let mut monitor = test_monitor_with_prefs(
            IssueMonitorConfig::default(),
            legacy_failed_prefs(repo.path(), 42),
        );
        scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-07-21T00:00:00Z");
        let mut candidates = Vec::new();
        if let Some(state) = fresh {
            let mut candidate = issue(42, &["bug"]);
            candidate.state = state;
            candidates.push(candidate);
        }

        scan_queued_candidates_with_provenance(
            &mut monitor,
            &candidates,
            IssueMonitorCandidateSource::Live,
            repo.path(),
            "2026-07-21T00:01:00Z",
        );

        assert!(monitor.prefs().failed_issues.is_empty());
        assert!(monitor.inbox_item(42).is_none());
        assert_eq!(monitor.queue_len(), 0);
    }
}

/// Issue #4087 AC-5: a cache fallback pass (GitHub unreachable, cache entry
/// missing) is not authoritative. The last observed queued row stays until a
/// complete live snapshot says otherwise, so a transient cache gap cannot make
/// the queue and `priority_order` disagree.
#[test]
fn cache_fallback_scan_keeps_the_last_observed_queued_row_when_its_cache_entry_is_missing() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[issue(4080, &["bug", "auto-merge"])],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-09-07T03:47:00Z",
    );
    assert_eq!(
        monitor.inbox_item(4080).map(|item| item.state),
        Some(MonitorInboxState::Queued)
    );

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-09-07T04:02:00Z",
    );

    assert_eq!(
        monitor.inbox_item(4080).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "a cache gap must not erase the last observed row"
    );
    assert!(monitor.agent_status().queue.contains(&4080));
}

#[test]
fn explicit_closed_candidate_removes_all_current_needs_human_state() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);
    monitor.terminal_queue_push(&[99], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(99, &["bug"]));
    monitor.escalate_to_needs_human(
        99,
        gwt::NeedsHumanKind::UserChoiceRequired,
        "unrelated failure",
    );
    let mut closed = issue(42, &["bug"]);
    closed.state = IssueMonitorIssueState::Closed;
    closed.updated_at = Some("2026-08-02T00:00:00Z".to_string());

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[closed],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-26T00:00:00Z",
    );

    assert!(!monitor.agent_status().needs_human.contains(&42));
    assert!(monitor.inbox_item(42).is_none());
    assert!(!monitor
        .prefs()
        .failed_issues
        .iter()
        .any(|failed| failed.issue_number == 42));
    assert!(!monitor
        .prefs()
        .autonomous_records
        .iter()
        .any(|record| record.issue_number == 42));
    assert_eq!(monitor.queue_len(), 0);
    assert_eq!(
        monitor.agent_status().needs_human,
        vec![99],
        "cleanup must preserve unrelated current work"
    );

    let restored = test_monitor_with_prefs(IssueMonitorConfig::default(), monitor.prefs());
    assert!(!restored.agent_status().needs_human.contains(&42));
    assert!(restored.inbox_item(42).is_none());
}

#[test]
fn explicit_close_neutralizes_undelivered_handoffs_but_preserves_delivered_history() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);
    monitor.set_autonomous_mode(true);
    monitor.absorb_autonomous_handoffs([
        question_handoff("pending", 42, AutonomousHandoffState::Pending, None),
        question_handoff("answered", 42, AutonomousHandoffState::Answered, None),
        question_handoff("resumed", 42, AutonomousHandoffState::Resumed, None),
        question_handoff(
            "delivered",
            42,
            AutonomousHandoffState::Resumed,
            Some("2026-08-20T01:00:00Z"),
        ),
        question_handoff("unrelated", 99, AutonomousHandoffState::Pending, None),
    ]);
    let mut closed = issue(42, &["bug"]);
    closed.state = IssueMonitorIssueState::Closed;

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[closed],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-26T00:00:00Z",
    );

    let handoffs = monitor.prefs().autonomous_handoffs;
    assert!(handoffs
        .iter()
        .any(|handoff| handoff.handoff_id == "delivered"));
    assert!(handoffs
        .iter()
        .any(|handoff| handoff.handoff_id == "unrelated"));
    assert!(!handoffs
        .iter()
        .any(|handoff| { handoff.issue_number == 42 && handoff.handoff_id != "delivered" }));
    assert!(monitor
        .resume_answered_autonomous_handoffs("2026-08-26T00:00:01Z")
        .is_empty());
    assert!(monitor
        .take_autonomous_resume_prompt(42, "2026-08-26T00:00:02Z")
        .is_none());
    assert!(!monitor.agent_status().needs_human.contains(&42));
}

#[test]
fn complete_live_absence_neutralizes_orphan_undelivered_handoffs() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    monitor.set_autonomous_mode(true);
    monitor.absorb_autonomous_handoffs([
        question_handoff("answered", 42, AutonomousHandoffState::Answered, None),
        question_handoff("resumed", 42, AutonomousHandoffState::Resumed, None),
        question_handoff(
            "delivered",
            42,
            AutonomousHandoffState::Resumed,
            Some("2026-08-20T01:00:00Z"),
        ),
    ]);

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:00:00Z",
    );

    let handoffs = monitor.prefs().autonomous_handoffs;
    assert_eq!(handoffs.len(), 1);
    assert_eq!(handoffs[0].handoff_id, "delivered");
    assert!(monitor
        .resume_answered_autonomous_handoffs("2026-08-26T00:00:01Z")
        .is_empty());
    assert!(monitor
        .take_autonomous_resume_prompt(42, "2026-08-26T00:00:02Z")
        .is_none());
}

#[test]
fn only_complete_live_absence_is_authoritative_closure_evidence() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);

    for source in [
        IssueMonitorCandidateSource::Cache,
        IssueMonitorCandidateSource::LiveIncomplete,
    ] {
        scan_queued_candidates_with_provenance(
            &mut monitor,
            &[],
            source,
            repo.path(),
            "2026-08-26T00:00:00Z",
        );
        assert!(
            monitor.agent_status().needs_human.contains(&42),
            "an incomplete {source:?} absence must fail open"
        );
    }

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:01:00Z",
    );

    assert!(!monitor.agent_status().needs_human.contains(&42));
    assert!(monitor.inbox_item(42).is_none());
    assert!(monitor.prefs().failed_issues.is_empty());
    assert!(monitor.prefs().autonomous_records.is_empty());
}

#[test]
fn baseline_live_open_fact_does_not_clear_legacy_needs_human_during_rebase() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);
    let legacy_prefs = monitor.prefs();

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[issue(42, &["bug"])],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:00:00Z",
    );
    monitor.rebase_daemon_driver_prefs(&legacy_prefs);

    assert_eq!(monitor.agent_status().needs_human, vec![42]);
    assert_eq!(
        monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::NeedsHuman)
    );
    assert_eq!(monitor.prefs().failed_issues.len(), 1);
    assert_eq!(monitor.prefs().autonomous_records.len(), 1);
}

#[test]
fn closure_survives_stale_rebase_and_newer_complete_live_reopen() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut closed_monitor = needs_human_monitor(42);
    let stale_prefs = closed_monitor.prefs();
    let mut stale_monitor =
        test_monitor_with_prefs(IssueMonitorConfig::default(), stale_prefs.clone());
    let mut initial_live = issue(42, &["bug"]);
    initial_live.updated_at = Some("2026-08-01T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut closed_monitor,
        &[initial_live],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:00:00Z",
    );
    let mut closed = issue(42, &["bug"]);
    closed.state = IssueMonitorIssueState::Closed;
    closed.updated_at = Some("2026-08-02T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut closed_monitor,
        &[closed],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-26T00:00:10Z",
    );
    closed_monitor.record_released(42);
    let closed_prefs = closed_monitor.prefs();

    let mut later_live =
        test_monitor_with_prefs(IssueMonitorConfig::default(), stale_prefs.clone());
    let mut concurrently_reopened = issue(42, &["bug"]);
    concurrently_reopened.updated_at = Some("2026-08-03T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut later_live,
        &[concurrently_reopened],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:00:30Z",
    );
    later_live.rebase_daemon_driver_prefs(&closed_prefs);
    assert_eq!(
        later_live.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "a later Live Open observed before rebase must beat the concurrent older close"
    );

    stale_monitor.rebase_daemon_driver_prefs(&closed_prefs);
    assert!(stale_monitor.agent_status().needs_human.is_empty());
    assert!(stale_monitor.prefs().failed_issues.is_empty());
    assert!(stale_monitor.prefs().autonomous_records.is_empty());

    closed_monitor.rebase_daemon_driver_prefs(&stale_prefs);
    assert!(
        closed_monitor.agent_status().needs_human.is_empty(),
        "an older disk snapshot must not resurrect closed companions"
    );

    let mut restarted =
        test_monitor_with_prefs(IssueMonitorConfig::default(), closed_monitor.prefs());
    scan_queued_candidates_with_provenance(
        &mut restarted,
        &[issue(42, &["bug"])],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-26T00:01:00Z",
    );
    assert!(
        restarted.inbox_item(42).is_none(),
        "a cached open row cannot supersede a durable closure"
    );
    scan_queued_candidates_with_provenance(
        &mut restarted,
        &[issue(42, &["bug"])],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:01:30Z",
    );
    assert!(
        restarted.inbox_item(42).is_none(),
        "an equal-revision stale Live row cannot supersede a closure"
    );

    let mut reopened = issue(42, &["bug"]);
    reopened.updated_at = Some("2026-08-03T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut restarted,
        &[reopened.clone()],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:02:00Z",
    );
    assert_eq!(
        restarted.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "a newer complete Live observation reopens normal monitoring"
    );

    let mut still_open = issue(42, &["bug"]);
    still_open.updated_at = Some("2026-08-04T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut restarted,
        &[still_open],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:02:30Z",
    );

    let mut stale_closed = issue(42, &["bug"]);
    stale_closed.state = IssueMonitorIssueState::Closed;
    stale_closed.updated_at = Some("2026-08-03T12:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut restarted,
        &[stale_closed],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-26T00:03:00Z",
    );
    assert_eq!(
        restarted.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "an older cached Closed observation cannot roll back a newer reopen"
    );
}

#[test]
fn newer_explicit_closed_revision_rejects_an_older_live_open_row() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);

    let mut initial_live = issue(42, &["bug"]);
    initial_live.updated_at = Some("2026-08-01T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[initial_live],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:00:00Z",
    );

    for revision in ["2026-08-02T00:00:00Z", "2026-08-04T00:00:00Z"] {
        let mut closed = issue(42, &["bug"]);
        closed.state = IssueMonitorIssueState::Closed;
        closed.updated_at = Some(revision.to_string());
        scan_queued_candidates_with_provenance(
            &mut monitor,
            &[closed],
            IssueMonitorCandidateSource::Cache,
            repo.path(),
            "2026-08-26T00:00:10Z",
        );
    }

    let mut stale_live = issue(42, &["bug"]);
    stale_live.updated_at = Some("2026-08-03T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[stale_live],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T00:00:20Z",
    );

    assert!(
        monitor.inbox_item(42).is_none(),
        "an older Live Open row cannot supersede the newest explicit Closed revision"
    );
}

#[test]
fn valid_live_open_revision_recovers_from_a_malformed_closed_floor() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);
    let mut closed = issue(42, &["bug"]);
    closed.state = IssueMonitorIssueState::Closed;
    closed.updated_at = Some("malformed-revision".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[closed],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-04T00:01:00Z",
    );

    let mut live_open = issue(42, &["bug"]);
    live_open.updated_at = Some("2026-08-05T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[live_open],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-05T00:01:00Z",
    );

    assert_eq!(
        monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "a malformed floor cannot permanently suppress a valid GitHub revision"
    );
}

#[test]
fn live_absence_preserves_a_newer_explicit_closed_revision() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);
    let mut closed = issue(42, &["bug"]);
    closed.state = IssueMonitorIssueState::Closed;
    closed.updated_at = Some("2026-08-04T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[closed],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-04T00:01:00Z",
    );
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2099-08-05T00:00:00Z",
    );

    let mut stale_live = issue(42, &["bug"]);
    stale_live.updated_at = Some("2026-08-03T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[stale_live],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-05T00:01:00Z",
    );

    assert!(
        monitor.inbox_item(42).is_none(),
        "absence may advance generation but must retain the explicit Closed revision fence"
    );
}

#[test]
fn explicit_closed_after_absence_blocks_same_revision_live_open() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    let mut open = issue(42, &["bug"]);
    open.updated_at = Some("2026-09-09T12:00:00Z".to_string());
    let mut closed = open.clone();
    closed.state = IssueMonitorIssueState::Closed;
    for issues in [vec![open.clone()], vec![], vec![closed], vec![open]] {
        scan_queued_candidates_with_provenance(
            &mut monitor,
            &issues,
            IssueMonitorCandidateSource::Live,
            repo.path(),
            "2026-09-09T13:00:00Z",
        );
    }
    assert!(monitor.inbox_item(42).is_none());
}

#[test]
fn next_live_scan_recovers_same_revision_open_after_inferred_absence() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    let mut open = issue(42, &["bug"]);
    open.updated_at = Some("2026-09-09T12:00:00Z".to_string());
    for issues in [vec![open.clone()], vec![]] {
        scan_queued_candidates_with_provenance(
            &mut monitor,
            &issues,
            IssueMonitorCandidateSource::Live,
            repo.path(),
            "2026-09-09T13:00:00Z",
        );
    }
    let stale_closed = monitor.prefs();
    assert!(monitor.inbox_item(42).is_none());

    for _ in 0..2 {
        scan_queued_candidates_with_provenance(
            &mut monitor,
            std::slice::from_ref(&open),
            IssueMonitorCandidateSource::Live,
            repo.path(),
            "2026-09-09T14:00:00Z",
        );
        monitor.rebase_daemon_driver_prefs(&stale_closed);
        assert_eq!(monitor.agent_status().inbox.len(), 1);
        assert_eq!(
            monitor.inbox_item(42).unwrap().state,
            MonitorInboxState::Queued
        );
    }
}

#[test]
fn same_state_rebase_combines_generation_with_the_newest_explicit_revision_floor() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut explicit_monitor = needs_human_monitor(42);
    let mut closed = issue(42, &["bug"]);
    closed.state = IssueMonitorIssueState::Closed;
    closed.updated_at = Some("2026-08-04T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut explicit_monitor,
        &[closed],
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-08-04T00:01:00Z",
    );

    let mut absence_monitor = needs_human_monitor(42);
    for observed_at in ["2099-08-05T00:00:00Z", "2099-08-06T00:00:00Z"] {
        scan_queued_candidates_with_provenance(
            &mut absence_monitor,
            &[],
            IssueMonitorCandidateSource::Live,
            repo.path(),
            observed_at,
        );
    }
    absence_monitor.rebase_daemon_driver_prefs(&explicit_monitor.prefs());

    let mut stale_live = issue(42, &["bug"]);
    stale_live.updated_at = Some("2026-08-03T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut absence_monitor,
        &[stale_live],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-07T00:00:00Z",
    );

    assert!(
        absence_monitor.inbox_item(42).is_none(),
        "same-state merge must retain the highest generation and newest explicit revision floor"
    );
}

#[test]
fn rebase_rejects_an_older_explicit_reopen_above_an_absence_revision_floor() {
    let local_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 3,
            state: IssueClosureState::Reopened,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: Some("2026-08-03T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let disk_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 2,
            state: IssueClosureState::Closed,
            evidence: IssueClosureEvidence::CompleteLiveAbsence,
            issue_updated_at: Some("2026-08-04T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), local_prefs);

    monitor.rebase_daemon_driver_prefs(&disk_prefs);

    let record = monitor
        .prefs()
        .closure_records
        .into_iter()
        .find(|record| record.issue_number == 42)
        .expect("merged closure record");
    assert_eq!(record.state, IssueClosureState::Closed);
    assert_eq!(record.generation, 3);
    assert_eq!(
        record.issue_updated_at.as_deref(),
        Some("2026-08-04T00:00:00Z")
    );
}

#[test]
fn higher_generation_absence_closes_open_even_when_its_floor_is_older() {
    let local_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 2,
            state: IssueClosureState::Reopened,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: Some("2026-08-05T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let disk_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 3,
            state: IssueClosureState::Closed,
            evidence: IssueClosureEvidence::CompleteLiveAbsence,
            issue_updated_at: Some("2026-08-04T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), local_prefs);

    monitor.rebase_daemon_driver_prefs(&disk_prefs);

    let record = monitor
        .prefs()
        .closure_records
        .into_iter()
        .find(|record| record.issue_number == 42)
        .expect("merged closure record");
    assert_eq!(record.state, IssueClosureState::Closed);
    assert_eq!(record.generation, 3);
    assert_eq!(
        record.issue_updated_at.as_deref(),
        Some("2026-08-04T00:00:00Z")
    );
}

/// Issue #4231: a paged list that misses one open Issue mints an absence
/// closure whose floor is the Issue's last observed revision. An Issue nobody
/// edits afterwards is observed Open at exactly that revision forever, so a tie
/// must reopen it or the Issue drops out of the inbox with no reason attached.
#[test]
fn live_open_at_the_absence_floor_revision_returns_the_issue_to_the_inbox() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    let open = issue(42, &["bug"]);
    scan_queued_candidates_with_provenance(
        &mut monitor,
        std::slice::from_ref(&open),
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-01T00:01:00Z",
    );
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-01T00:02:00Z",
    );
    assert!(
        monitor.inbox_item(42).is_none(),
        "the absence closes the row"
    );

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[open],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-01T00:03:00Z",
    );

    assert_eq!(
        monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "an Open observation at the absence floor revision refutes the absence"
    );
}

/// Issue #4231 AC-2: an open Issue a closure record keeps out of the inbox is
/// named in the status instead of vanishing without a row.
#[test]
fn status_names_open_issues_a_closure_record_holds_out_of_the_inbox() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    let open = issue(42, &["bug"]);
    for (source, observed, at) in [
        (
            IssueMonitorCandidateSource::Live,
            true,
            "2026-08-01T00:01:00Z",
        ),
        (
            IssueMonitorCandidateSource::Live,
            false,
            "2026-08-01T00:02:00Z",
        ),
        (
            IssueMonitorCandidateSource::Cache,
            true,
            "2026-08-01T00:03:00Z",
        ),
    ] {
        let issues = if observed { vec![open.clone()] } else { vec![] };
        scan_queued_candidates_with_provenance(&mut monitor, &issues, source, repo.path(), at);
    }

    assert!(
        monitor.inbox_item(42).is_none(),
        "a cache scan cannot reopen"
    );
    assert_eq!(monitor.agent_status().closure_held, vec![42]);

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[open],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-01T00:04:00Z",
    );
    assert!(monitor.agent_status().closure_held.is_empty());
}

/// Issue #4231: the reopen at the floor revision must survive the cross-process
/// rebase in both directions; the tie is decided by generation, not by state.
#[test]
fn rebase_keeps_a_newer_generation_reopen_at_the_absence_floor_revision() {
    let reopened = IssueClosureRecord {
        issue_number: 42,
        generation: 3,
        state: IssueClosureState::Reopened,
        evidence: IssueClosureEvidence::ExplicitRevision,
        issue_updated_at: Some("2026-08-04T00:00:00Z".to_string()),
        reopened_after_close: false,
    };
    let absence = IssueClosureRecord {
        issue_number: 42,
        generation: 2,
        state: IssueClosureState::Closed,
        evidence: IssueClosureEvidence::CompleteLiveAbsence,
        issue_updated_at: Some("2026-08-04T00:00:00Z".to_string()),
        reopened_after_close: false,
    };
    for (local, disk) in [
        (reopened.clone(), absence.clone()),
        (absence.clone(), reopened.clone()),
    ] {
        let prefs = |record: IssueClosureRecord| IssueMonitorPrefs {
            closure_records: vec![record].into(),
            ..IssueMonitorPrefs::default()
        };
        let mut monitor =
            test_monitor_with_prefs(IssueMonitorConfig::default(), prefs(local.clone()));

        monitor.rebase_daemon_driver_prefs(&prefs(disk));

        let record = monitor
            .prefs()
            .closure_records
            .into_iter()
            .find(|record| record.issue_number == 42)
            .expect("merged closure record");
        assert_eq!(
            (record.state, record.generation),
            (IssueClosureState::Reopened, 3),
            "local {:?}",
            local.state
        );
    }
}

#[test]
fn revision_winner_preserves_the_highest_merged_generation() {
    let local_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 100,
            state: IssueClosureState::Closed,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: Some("2026-08-04T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let disk_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 2,
            state: IssueClosureState::Reopened,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: Some("2026-08-05T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), local_prefs);

    monitor.rebase_daemon_driver_prefs(&disk_prefs);

    let record = monitor
        .prefs()
        .closure_records
        .into_iter()
        .find(|record| record.issue_number == 42)
        .expect("merged closure record");
    assert_eq!(record.state, IssueClosureState::Reopened);
    assert_eq!(record.generation, 100);
    assert_eq!(
        record.issue_updated_at.as_deref(),
        Some("2026-08-05T00:00:00Z")
    );
}

#[test]
fn equal_explicit_revision_conflict_prefers_closed_over_higher_generation_reopen() {
    let local_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 3,
            state: IssueClosureState::Reopened,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: Some("2026-08-05T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let disk_prefs = IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation: 2,
            state: IssueClosureState::Closed,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: Some("2026-08-05T00:00:00Z".to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), local_prefs);

    monitor.rebase_daemon_driver_prefs(&disk_prefs);

    let record = monitor
        .prefs()
        .closure_records
        .into_iter()
        .find(|record| record.issue_number == 42)
        .expect("merged closure record");
    assert_eq!(record.state, IssueClosureState::Closed);
    assert_eq!(record.generation, 3);
}

#[test]
fn explicit_closed_evidence_survives_equivalent_timestamp_absence_rebase() {
    let prefs = |generation, evidence, revision: &str| IssueMonitorPrefs {
        closure_records: vec![IssueClosureRecord {
            issue_number: 42,
            generation,
            state: IssueClosureState::Closed,
            evidence,
            issue_updated_at: Some(revision.to_string()),
            reopened_after_close: false,
        }]
        .into(),
        ..IssueMonitorPrefs::default()
    };
    let mut monitor = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        prefs(
            3,
            IssueClosureEvidence::CompleteLiveAbsence,
            "2026-09-09T12:00:00+00:00",
        ),
    );
    monitor.rebase_daemon_driver_prefs(&prefs(
        2,
        IssueClosureEvidence::ExplicitRevision,
        "2026-09-09T12:00:00Z",
    ));
    let mut open = issue(42, &["bug"]);
    open.updated_at = Some("2026-09-09T12:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[open],
        IssueMonitorCandidateSource::Live,
        Path::new("."),
        "2026-09-10T00:00:00Z",
    );
    assert!(monitor.inbox_item(42).is_none());
}

#[test]
fn complete_live_open_reopens_after_adopted_absence_across_clock_domains() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);
    let mut initial_live = issue(42, &["bug"]);
    initial_live.updated_at = Some("2026-08-01T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[initial_live],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-01T00:00:00Z",
    );
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-02T00:00:00Z",
    );
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-04T00:00:00Z",
    );

    let mut live_open = issue(42, &["bug"]);
    live_open.updated_at = Some("2026-08-03T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[live_open],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-05T00:00:00Z",
    );

    assert_eq!(
        monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "a later complete-Live Open observation must not be blocked by an unrelated local clock"
    );
}

#[test]
fn complete_live_open_reopens_after_an_adopted_direct_release() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut monitor = needs_human_monitor(42);
    let mut initial_live = issue(42, &["bug"]);
    initial_live.updated_at = Some("2026-08-01T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[initial_live],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-01T00:00:00Z",
    );
    monitor.record_released(42);

    let mut live_open = issue(42, &["bug"]);
    live_open.updated_at = Some("2026-08-02T00:00:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[live_open],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-05T00:00:00Z",
    );

    assert_eq!(
        monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "a later complete-Live Open observation supersedes an adopted local release"
    );
}

#[test]
fn unseen_live_open_loses_to_concurrent_absence_until_the_next_live_scan() {
    let repo = tempfile::tempdir().expect("tempdir");
    let mut closing_monitor = needs_human_monitor(42);
    let stale_prefs = closing_monitor.prefs();
    let mut stale_monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), stale_prefs);

    scan_queued_candidates_with_provenance(
        &mut closing_monitor,
        &[],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2099-08-26T12:05:00Z",
    );
    let closed_prefs = closing_monitor.prefs();

    let mut open = issue(42, &["bug"]);
    open.updated_at = Some("2026-08-26T12:01:00Z".to_string());
    scan_queued_candidates_with_provenance(
        &mut stale_monitor,
        std::slice::from_ref(&open),
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T12:02:00Z",
    );
    stale_monitor.rebase_daemon_driver_prefs(&closed_prefs);
    assert!(
        stale_monitor.inbox_item(42).is_none(),
        "an unseen stale writer loses its generation tie to Closed"
    );

    scan_queued_candidates_with_provenance(
        &mut stale_monitor,
        &[open],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-08-26T12:03:00Z",
    );
    assert_eq!(
        stale_monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Queued),
        "after adopting Closed, the next positive complete-Live scan reopens without clock comparison"
    );
}

#[test]
fn cache_or_failed_resolver_does_not_mutate_legacy_migration_state() {
    let repo = init_resolvable_git_repo();
    let candidate = issue(42, &["bug"]);
    let mut cached = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        legacy_failed_prefs(repo.path(), 42),
    );
    scan_queued_candidates_with_provenance(
        &mut cached,
        std::slice::from_ref(&candidate),
        IssueMonitorCandidateSource::Cache,
        repo.path(),
        "2026-07-21T00:00:00Z",
    );
    assert_eq!(
        cached.prefs().legacy_git_launch_failure_migration_version,
        0
    );
    assert_eq!(cached.prefs().failed_issues.len(), 1);
    assert_eq!(
        cached.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::AgentFailed)
    );

    let non_repo = tempfile::tempdir().expect("non-repo tempdir");
    let mut unresolved = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        legacy_failed_prefs(non_repo.path(), 42),
    );
    scan_queued_candidates_with_provenance(
        &mut unresolved,
        &[candidate],
        IssueMonitorCandidateSource::Live,
        non_repo.path(),
        "2026-07-21T00:00:00Z",
    );
    assert_eq!(
        unresolved
            .prefs()
            .legacy_git_launch_failure_migration_version,
        0
    );
    assert_eq!(unresolved.prefs().failed_issues.len(), 1);
}

#[test]
fn migration_preserves_windows_needs_human_and_all_unrelated_prefs() {
    let repo = init_resolvable_git_repo();
    let target_message = legacy_3272_failure(repo.path());
    let mut prefs = legacy_failed_prefs(repo.path(), 42);
    prefs.max_active_agents = 4;
    prefs.max_active_agents_mode = gwt::issue_monitor::IssueMonitorMaxActiveMode::Manual;
    prefs.priority_order = vec![99, 45, 44, 43, 42];
    prefs
        .launching_issues
        .push(gwt::IssueMonitorLaunchingIssue {
            issue_number: 99,
            claimed_at: Some("2026-07-21T00:00:00Z".to_string()),
        });
    prefs.merged_issues.push(88);
    prefs.autonomous_mode = true;
    prefs.autonomous_tuning.max_attempts = 9;
    prefs.failed_issues.extend([
        IssueMonitorFailedIssue {
            issue_number: 43,
            message: target_message.clone(),
            window_id: Some("tab::agent-43".to_string()),
        },
        IssueMonitorFailedIssue {
            issue_number: 44,
            message: "unrelated failure".to_string(),
            window_id: None,
        },
        IssueMonitorFailedIssue {
            issue_number: 45,
            message: target_message,
            window_id: None,
        },
    ]);
    prefs.autonomous_records.push(AutonomousIssueRecord {
        issue_number: 45,
        phase: AutonomousPhase::NeedsHuman,
        active_launch_id: None,
        attempts: 6,
        non_agent_attempts: 0,
        acceptance_snapshot: None,
        review_criteria: None,
        retry_not_before: None,
        retry_hold_reason: None,
        retry_hold_provider: None,
        last_heartbeat: Some("2026-07-20T00:00:00Z".to_string()),
        pr_number: None,
        reviewed_sha: None,
        review_passed: None,
        wait: None,
        wait_control: None,
        needs_human_kind: None,
        steering: None,
        review_dispatch_hold: None,
        last_failure_message: None,
        transient_retry_streak: 0,
        work_failure: None,
        started_ahead_of: Vec::new(),
        pm_resumes: 0,
        delivering_since: None,
        deliver_fix_loops: 0,
        review_attempts: None,
        merged_evidence_reviews: Vec::new(),
        gate_hold: None,
        switch_halt: None,
        cancelled_claim_phase: None,
    });
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs);
    scan_queued_candidates(
        &mut monitor,
        &[
            issue(42, &["bug"]),
            issue(43, &["bug"]),
            issue(44, &["bug"]),
            issue(45, &["auto-merge"]),
        ],
        "2026-07-21T00:00:00Z",
    );
    monitor
        .inbox
        .iter_mut()
        .find(|item| item.issue.number == 45)
        .expect("needs-human row")
        .state = MonitorInboxState::NeedsHuman;

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[
            issue(42, &["bug"]),
            issue(43, &["bug"]),
            issue(44, &["bug"]),
            issue(45, &["auto-merge"]),
            issue(99, &["bug"]),
        ],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-07-21T00:01:00Z",
    );

    let after = monitor.prefs();
    assert_eq!(after.max_active_agents, 4);
    assert_eq!(after.priority_order, vec![99, 45, 44, 43, 42]);
    assert_eq!(after.launching_issues[0].issue_number, 99);
    assert!(
        after.merged_issues.is_empty(),
        "an absent legacy completion is tombstoned by a complete Live snapshot"
    );
    assert!(after.autonomous_mode);
    assert_eq!(after.autonomous_tuning.max_attempts, 9);
    assert_eq!(after.autonomous_records[0].attempts, 6);
    assert!(after
        .failed_issues
        .iter()
        .all(|failed| failed.issue_number != 42));
    assert!(after.failed_issues.iter().any(|failed| {
        failed.issue_number == 43 && failed.window_id.as_deref() == Some("tab::agent-43")
    }));
    assert!(after
        .failed_issues
        .iter()
        .any(|failed| failed.issue_number == 44 && failed.message == "unrelated failure"));
    assert!(after
        .failed_issues
        .iter()
        .any(|failed| failed.issue_number == 45));
    assert_eq!(
        monitor.inbox_item(45).map(|item| item.state),
        Some(MonitorInboxState::NeedsHuman)
    );
}

#[test]
fn migration_rederives_banner_from_unrelated_failure() {
    let repo = init_resolvable_git_repo();
    let mut prefs = legacy_failed_prefs(repo.path(), 42);
    prefs.failed_issues.push(IssueMonitorFailedIssue {
        issue_number: 99,
        message: "unrelated failure".to_string(),
        window_id: None,
    });
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs);
    scan_queued_candidates(
        &mut monitor,
        &[issue(42, &["bug"]), issue(99, &["bug"])],
        "2026-07-21T00:00:00Z",
    );

    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[issue(42, &["bug"]), issue(99, &["bug"])],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-07-21T00:01:00Z",
    );

    assert_eq!(
        monitor.status_view().last_error.as_deref(),
        Some("issue #99: unrelated failure")
    );
}

#[test]
fn legacy_failure_migration_is_one_shot_even_when_no_initial_target_exists() {
    let repo = init_resolvable_git_repo();
    let prefs = IssueMonitorPrefs {
        enabled: true,
        legacy_git_launch_failure_migration_version: 0,
        ..IssueMonitorPrefs::default()
    };
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs);
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[issue(42, &["bug"])],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-07-21T00:00:00Z",
    );
    assert_eq!(
        monitor.prefs().legacy_git_launch_failure_migration_version,
        LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
    );

    monitor.record_launch_failed(42, legacy_3272_failure(repo.path()));
    scan_queued_candidates_with_provenance(
        &mut monitor,
        &[issue(42, &["bug"])],
        IssueMonitorCandidateSource::Live,
        repo.path(),
        "2026-07-21T00:01:00Z",
    );
    let persisted = monitor.prefs();
    assert_eq!(persisted.failed_issues.len(), 1);
    assert_eq!(
        monitor.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::LaunchFailed)
    );
    assert_eq!(monitor.queue_len(), 0);
}

/// Issue #4436 AC-1 / AC-2: a readiness read that failed for one Issue is
/// reported on that Issue's own row, and the pass is not declared failed.
///
/// One SPEC Issue whose cache entry could not be parsed used to publish
/// `issue readiness refresh failed: …` as the monitor-wide `last_error`, which
/// put `issue.monitor.status` into `error` for a scan whose list and whose
/// other Issues had refreshed completely. The reason never reached the row it
/// described, so the only way to find the Issue was to read the banner.
#[test]
fn a_readiness_refresh_failure_lands_on_its_own_row_not_on_the_whole_scan() {
    let repo = init_resolvable_git_repo();
    let mut monitor = test_monitor(IssueMonitorConfig::default());
    monitor.set_gui_connected(true);

    let loaded = LoadedIssueMonitorCandidates {
        linked_prs: Default::default(),
        open_pr_observations: std::collections::BTreeMap::new(),
        open_pr_observed_at: None,
        issues: vec![issue(4378, &["bug"]), spec_issue(4388, &[])],
        urgent_assignments: Default::default(),
        source: IssueMonitorCandidateSource::Live,
        live_error: None,
        readiness_failures: vec![gwt::IssueReadinessFailure {
            number: 4388,
            reason: "targeted refresh parse failed: broken index map".to_string(),
        }],
        issue_parents: Default::default(),
    };

    admit_test_candidates(&mut monitor, &loaded.issues, "2026-08-01T00:00:00Z");
    scan_loaded_issue_monitor_candidates(
        &mut monitor,
        &loaded,
        repo.path(),
        "2026-09-16T02:35:00Z",
    );

    let skipped = monitor.inbox_item(4388).expect("skipped row");
    assert_eq!(skipped.state, MonitorInboxState::NotReady);
    assert!(
        skipped
            .exclusion_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("broken index map")),
        "the row must carry its own reason, got {:?}",
        skipped.exclusion_reason
    );

    let unrelated = monitor.inbox_item(4378).expect("unrelated row");
    assert_eq!(
        unrelated.state,
        MonitorInboxState::Queued,
        "an unrelated Issue keeps its place in the queue"
    );
    assert_eq!(
        monitor.status_view().last_error,
        None,
        "one skipped Issue is not a failed readiness refresh"
    );
}

#[test]
fn legacy_3272_recovery_respects_priority_capacity_and_idempotency() {
    let repo = init_resolvable_git_repo();
    let mut prefs = legacy_failed_prefs(repo.path(), 42);
    prefs.max_active_agents = 2;
    prefs.max_active_agents_mode = gwt::issue_monitor::IssueMonitorMaxActiveMode::Manual;
    prefs.priority_order = vec![43, 42];
    let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs);
    monitor.set_gui_connected(true);

    let loaded = LoadedIssueMonitorCandidates {
        linked_prs: Default::default(),
        open_pr_observations: std::collections::BTreeMap::new(),
        open_pr_observed_at: None,
        issues: vec![issue(42, &["bug"]), issue(43, &["enhancement"])],
        urgent_assignments: Default::default(),
        source: IssueMonitorCandidateSource::Live,
        live_error: None,
        readiness_failures: Vec::new(),
        issue_parents: Default::default(),
    };
    admit_test_candidates(&mut monitor, &loaded.issues, "2026-08-01T00:00:00Z");
    scan_loaded_issue_monitor_candidates(
        &mut monitor,
        &loaded,
        repo.path(),
        "2026-07-21T00:00:00Z",
    );
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(42, vec![]));
    client.seed(github_issue_number(43, vec![]));

    let first = monitor.claim_next_launch_requests_with_active_cap(
        &client,
        "host-a/session-a",
        "2026-07-21T00:01:00Z",
        1,
    );
    let repeated = monitor.claim_next_launch_requests_with_active_cap(
        &client,
        "host-a/session-a",
        "2026-07-21T00:02:00Z",
        1,
    );

    assert_eq!(first.len(), 1);
    assert_eq!(first[0].issue_number, 43, "existing priority path wins");
    assert!(repeated.is_empty(), "active cap prevents duplicate claim");
    assert_eq!(monitor.active_count(), 1);
    assert_eq!(monitor.queue_len(), 1);
    assert_eq!(client.comments(IssueNumber(43)).len(), 1);
    assert!(client.comments(IssueNumber(42)).is_empty());
}

#[test]
fn newer_disk_migration_is_adopted_but_equal_marker_keeps_fresh_failure() {
    let project_root = PathBuf::from("/tmp/gwt-adoption-project");
    let target = IssueMonitorFailedIssue {
        issue_number: 42,
        message: legacy_3272_failure(&project_root),
        window_id: None,
    };
    let unrelated = IssueMonitorFailedIssue {
        issue_number: 99,
        message: "unrelated failure".to_string(),
        window_id: Some("tab::agent-99".to_string()),
    };
    let mut outgoing = IssueMonitorPrefs {
        legacy_git_launch_failure_migration_version: 0,
        failed_issues: vec![target.clone()],
        ..IssueMonitorPrefs::default()
    };
    let disk = IssueMonitorPrefs {
        legacy_git_launch_failure_migration_version: LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
        failed_issues: vec![unrelated.clone()],
        ..IssueMonitorPrefs::default()
    };
    assert!(outgoing.adopt_newer_legacy_git_launch_failure_migration(&disk));
    assert_eq!(
        outgoing.legacy_git_launch_failure_migration_version,
        LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
    );
    assert_eq!(outgoing.failed_issues, vec![unrelated.clone()]);

    outgoing.failed_issues.push(target.clone());
    let equal_disk = IssueMonitorPrefs {
        legacy_git_launch_failure_migration_version: LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
        failed_issues: vec![unrelated.clone()],
        ..IssueMonitorPrefs::default()
    };
    assert!(!outgoing.adopt_newer_legacy_git_launch_failure_migration(&equal_disk));
    assert!(outgoing.failed_issues.contains(&target));

    let mut state = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        IssueMonitorPrefs {
            enabled: true,
            legacy_git_launch_failure_migration_version: 0,
            failed_issues: vec![target.clone()],
            ..IssueMonitorPrefs::default()
        },
    );
    scan_queued_candidates(&mut state, &[issue(42, &["bug"])], "2026-07-21T00:00:00Z");
    assert!(state.adopt_newer_legacy_git_launch_failure_migration_from_prefs(&disk));
    assert!(state.inbox_item(42).is_none(), "stale failed row removed");
    assert_eq!(state.prefs().failed_issues, vec![unrelated]);

    state.record_launch_failed(42, target.message.clone());
    assert!(
        !state.adopt_newer_legacy_git_launch_failure_migration_from_prefs(&equal_disk),
        "equal marker cannot erase a failure recorded after migration"
    );
    assert!(state
        .prefs()
        .failed_issues
        .iter()
        .any(|failed| failed.issue_number == 42));
}

#[test]
fn newer_disk_failure_adoption_cancels_stale_pending_launch_and_reconciles_inbox() {
    let mut state = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        IssueMonitorPrefs {
            enabled: true,
            max_active_agents: 2,
            max_active_agents_mode: gwt::issue_monitor::IssueMonitorMaxActiveMode::Manual,
            legacy_git_launch_failure_migration_version: 0,
            ..IssueMonitorPrefs::default()
        },
    );
    state.set_gui_connected(true);
    scan_queued_candidates(&mut state, &[issue(99, &["bug"])], "2026-07-21T00:00:00Z");
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(99, vec![]));
    let launches = state.claim_next_launch_requests_with_active_cap(
        &client,
        "host-a/session-a",
        "2026-07-21T00:00:10Z",
        1,
    );
    assert_eq!(launches.len(), 1);
    assert_eq!(state.active_count(), 1);

    let disk = IssueMonitorPrefs {
        legacy_git_launch_failure_migration_version: LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
        failed_issues: vec![IssueMonitorFailedIssue {
            issue_number: 99,
            message: "unrelated failure retained on disk".to_string(),
            window_id: None,
        }],
        ..IssueMonitorPrefs::default()
    };

    assert!(state.adopt_newer_legacy_git_launch_failure_migration_from_prefs(&disk));
    assert!(state.take_pending_launch_requests().is_empty());
    assert_eq!(
        state.active_count(),
        0,
        "cancelled pending launch frees slot"
    );
    assert_eq!(state.queue_len(), 0);
    let item = state.inbox_item(99).expect("retained failure row");
    assert_eq!(item.state, MonitorInboxState::AgentFailed);
    assert_eq!(
        item.error_message.as_deref(),
        Some("unrelated failure retained on disk")
    );
}

#[test]
fn newer_disk_failure_adoption_preserves_real_launched_window_across_roundtrip_and_scan() {
    let mut state = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        IssueMonitorPrefs {
            enabled: true,
            legacy_git_launch_failure_migration_version: 0,
            launched_issues: vec![gwt::IssueMonitorLaunchedIssue {
                issue_number: 42,
                window_id: "tab::agent-42".to_string(),
            }],
            ..IssueMonitorPrefs::default()
        },
    );
    scan_queued_candidates(&mut state, &[issue(42, &["bug"])], "2026-07-21T00:00:00Z");
    assert_eq!(
        state.inbox_item(42).map(|item| item.state),
        Some(MonitorInboxState::Launched)
    );

    let disk = IssueMonitorPrefs {
        legacy_git_launch_failure_migration_version: LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
        failed_issues: vec![IssueMonitorFailedIssue {
            issue_number: 42,
            message: "stale disk failure for a live launch".to_string(),
            window_id: Some("tab::stale-agent-42".to_string()),
        }],
        ..IssueMonitorPrefs::default()
    };

    assert!(state.adopt_newer_legacy_git_launch_failure_migration_from_prefs(&disk));
    assert_eq!(state.active_count(), 1);
    let launched = state.inbox_item(42).expect("live launched row");
    assert_eq!(launched.state, MonitorInboxState::Launched);
    assert_eq!(
        launched.launched_window_id.as_deref(),
        Some("tab::agent-42")
    );
    let persisted = state.prefs();
    assert!(persisted
        .failed_issues
        .iter()
        .all(|failed| failed.issue_number != 42));
    assert_eq!(persisted.launched_issues[0].window_id, "tab::agent-42");

    let mut restored = test_monitor_with_prefs(IssueMonitorConfig::default(), persisted);
    scan_queued_candidates(
        &mut restored,
        &[issue(42, &["bug"])],
        "2026-07-21T00:01:00Z",
    );
    assert_eq!(restored.active_count(), 1);
    let restored_item = restored.inbox_item(42).expect("restored launched row");
    assert_eq!(restored_item.state, MonitorInboxState::Launched);
    assert_eq!(
        restored_item.launched_window_id.as_deref(),
        Some("tab::agent-42")
    );
    assert!(restored
        .prefs()
        .failed_issues
        .iter()
        .all(|failed| failed.issue_number != 42));
}

#[test]
fn prefs_newer_disk_failure_adoption_preserves_real_launch_and_reconciles_unbound_launch() {
    let mut outgoing = IssueMonitorPrefs {
        enabled: true,
        max_active_agents: 3,
        legacy_git_launch_failure_migration_version: 0,
        launched_issues: vec![gwt::IssueMonitorLaunchedIssue {
            issue_number: 42,
            window_id: "tab::agent-42".to_string(),
        }],
        launching_issues: vec![gwt::IssueMonitorLaunchingIssue {
            issue_number: 43,
            claimed_at: Some("2026-07-21T00:00:00Z".to_string()),
        }],
        ..IssueMonitorPrefs::default()
    };
    let disk = IssueMonitorPrefs {
        legacy_git_launch_failure_migration_version: LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
        failed_issues: vec![
            IssueMonitorFailedIssue {
                issue_number: 42,
                message: "stale failure for real launch".to_string(),
                window_id: Some("tab::stale-agent-42".to_string()),
            },
            IssueMonitorFailedIssue {
                issue_number: 43,
                message: "authoritative unbound launch failure".to_string(),
                window_id: None,
            },
            IssueMonitorFailedIssue {
                issue_number: 99,
                message: "unrelated authoritative failure".to_string(),
                window_id: Some("tab::agent-99".to_string()),
            },
        ],
        ..IssueMonitorPrefs::default()
    };

    assert!(outgoing.adopt_newer_legacy_git_launch_failure_migration(&disk));
    assert_eq!(outgoing.launched_issues[0].issue_number, 42);
    assert_eq!(outgoing.launched_issues[0].window_id, "tab::agent-42");
    assert!(outgoing
        .failed_issues
        .iter()
        .all(|failed| failed.issue_number != 42));
    assert!(outgoing
        .launching_issues
        .iter()
        .all(|launching| launching.issue_number != 43));
    assert_eq!(
        outgoing
            .failed_issues
            .iter()
            .map(|failed| failed.issue_number)
            .collect::<Vec<_>>(),
        vec![43, 99]
    );
    assert!(outgoing.launched_issues.iter().all(|launched| {
        outgoing
            .failed_issues
            .iter()
            .all(|failed| failed.issue_number != launched.issue_number)
    }));

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("issue-monitor.json");
    save_issue_monitor_prefs(&path, &outgoing).expect("save adopted prefs");
    let loaded = load_issue_monitor_prefs(&path).expect("reload adopted prefs");
    let mut state = test_monitor_with_prefs(IssueMonitorConfig::default(), loaded);
    scan_queued_candidates(
        &mut state,
        &[
            issue(42, &["bug"]),
            issue(43, &["bug"]),
            issue(99, &["bug"]),
        ],
        "2026-07-21T00:01:00Z",
    );

    assert_eq!(state.active_count(), 1);
    let launched = state.inbox_item(42).expect("restored real launch");
    assert_eq!(launched.state, MonitorInboxState::Launched);
    assert_eq!(
        launched.launched_window_id.as_deref(),
        Some("tab::agent-42")
    );
    assert_eq!(
        state.inbox_item(43).map(|item| item.state),
        Some(MonitorInboxState::AgentFailed)
    );
    assert!(state
        .prefs()
        .failed_issues
        .iter()
        .all(|failed| failed.issue_number != 42));
}

// ---------------------------------------------------------------------------
// Issue #3633 AC-5: a monitor that is not scanning must be observable.
//
// The failure this Issue re-registered was not that the queue stopped — it was
// that the queue stopped while `issue.monitor.status` looked completely
// healthy. `status_view_at` already projected staleness, but the agent-facing
// snapshot never used it, the projection bailed out when no scan had *ever*
// happened, and the persisted preferences carried no scan timestamp at all, so
// a reader outside the running driver had nothing to compare against.
// ---------------------------------------------------------------------------

/// A scan timestamp that lives only in the driver's memory cannot answer
/// "is anything scanning this project?" — which is exactly the question a
/// PM or an operator asks when the queue stops moving.
#[test]
fn the_last_scan_time_survives_a_prefs_roundtrip() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    scan_queued_candidates(&mut monitor, &[], "2026-07-27T10:00:00Z");

    let prefs = monitor.prefs();
    assert_eq!(prefs.last_scan_at.as_deref(), Some("2026-07-27T10:00:00Z"));

    let restored = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs);
    assert_eq!(
        restored.status_view().last_scan_at.as_deref(),
        Some("2026-07-27T10:00:00Z"),
        "a reader that only has the persisted prefs must still see the last scan"
    );
}

/// The #3633 state itself: the monitor is enabled with a full queue and no
/// driver has ever scanned. Before this, every field said "healthy".
#[test]
fn agent_status_at_flags_a_monitor_that_has_never_scanned() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });
    monitor.set_priority_order(vec![42]);

    let status = monitor.agent_status_at("2026-07-27T10:00:00Z");

    assert!(
        status
            .scan_stall
            .as_deref()
            .is_some_and(|reason| reason.contains("never")),
        "a monitor that has never scanned must say so: {:?}",
        status.scan_stall
    );
}

#[test]
fn agent_status_at_flags_a_scan_that_stopped_advancing() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });
    scan_queued_candidates(&mut monitor, &[], "2026-07-27T10:00:00Z");

    let current = monitor.agent_status_at("2026-07-27T10:00:29Z");
    assert_eq!(
        current.scan_stall, None,
        "a monitor inside its poll window is not stalled"
    );

    let stalled = monitor.agent_status_at("2026-07-27T10:00:30Z");
    assert!(
        stalled
            .scan_stall
            .as_deref()
            .is_some_and(|reason| reason.contains("2026-07-27T10:00:00Z")),
        "a stalled scan must name the last scan it managed: {:?}",
        stalled.scan_stall
    );
}

/// A disabled monitor is stopped on purpose; reporting it as stalled would
/// train readers to ignore the field.
#[test]
fn agent_status_at_stays_quiet_for_a_disabled_monitor() {
    let monitor = test_monitor(IssueMonitorConfig {
        enabled: false,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });

    assert_eq!(
        monitor.agent_status_at("2026-07-27T10:00:00Z").scan_stall,
        None
    );
}

/// Issue #3683: an arbitrary claim comment for staleness scenarios. The
/// incident fixture on #3287 carried claims in the pre-identity-migration
/// owner format (`AkioJinsenji:9720`) whose deterministic claim ids embed
/// that owner, so collisions with current-format claims are impossible.
fn claim_comment_with(
    comment_id: u64,
    claim_id: &str,
    owner: &str,
    issue_number: u64,
    heartbeat_at: &str,
    expires_at: &str,
) -> CommentSnapshot {
    let claim = ClaimComment {
        comment_id: Some(CommentId(comment_id)),
        claim_id: claim_id.to_string(),
        owner: owner.to_string(),
        issue_number,
        status: ClaimStatus::Active,
        heartbeat_at: heartbeat_at.to_string(),
        expires_at: expires_at.to_string(),
        launched_work_id: Some(format!("work/issue-{issue_number}")),
    };
    CommentSnapshot {
        id: CommentId(comment_id),
        body: render_claim_comment(&claim),
        updated_at: UpdatedAt::new("t1"),
        origin: None,
    }
}

/// Issue #3683 AC-1: a `BlockedByClaim` hold is only as durable as the claim
/// behind it. Once the recorded claim expiry passes, the next claim cycle must
/// return the issue to the queue and launch it instead of starving it forever.
#[test]
fn expired_claim_block_requeues_and_launches_on_next_claim_cycle() {
    let client = FakeIssueClient::new();
    // The foreign claim expires at 10:30 and is never released.
    client.seed(github_issue_number(
        42,
        vec![claim_comment("host-b/session-b")],
    ));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-06-23T10:01:00Z");

    let launches =
        monitor.claim_next_launch_requests(&client, "host-a/session-a", "2026-06-23T10:01:00Z");
    assert!(
        launches.is_empty(),
        "a live foreign claim blocks the launch"
    );
    assert_eq!(
        monitor.inbox_item(42).expect("blocked item").state,
        MonitorInboxState::BlockedByClaim
    );

    // A scan between the claim cycles must not resurrect or erase the hold.
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-06-23T10:31:00Z");

    let launches =
        monitor.claim_next_launch_requests(&client, "host-a/session-a", "2026-06-23T10:31:00Z");
    assert_eq!(
        launches.len(),
        1,
        "an expired claim must stop blocking the launch"
    );
    assert_eq!(launches[0].issue_number, 42);
    assert_eq!(
        monitor.inbox_item(42).expect("recovered item").state,
        MonitorInboxState::Launching
    );
}

/// Issue #5056 AC-3: a row distinguishes an absent claim from its known
/// expiry, including while its implementation is still running.
#[test]
fn claim_diagnostics_distinguish_unclaimed_active_and_expired() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(42, vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        claim_ttl_secs: 30,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-10-08T10:00:00Z");
    let status = serde_json::to_value(monitor.agent_status_at("2026-10-08T10:00:00Z")).unwrap();
    assert_eq!(
        status["inbox"][0]["claim_diagnostics"]["state"],
        "unclaimed"
    );

    assert_eq!(
        monitor
            .claim_next_launch_requests(&client, "host-a/user/1", "2026-10-08T10:00:00Z")
            .len(),
        1
    );
    let status = serde_json::to_value(monitor.agent_status_at("2026-10-08T10:00:01Z")).unwrap();
    assert_eq!(status["inbox"][0]["claim_diagnostics"]["state"], "active");
    assert_eq!(
        status["inbox"][0]["claim_expires_at"],
        "2026-10-08T10:00:30Z"
    );

    let status = serde_json::to_value(monitor.agent_status_at("2026-10-08T10:00:31Z")).unwrap();
    assert_eq!(status["inbox"][0]["claim_diagnostics"]["state"], "expired");
    assert_eq!(
        status["inbox"][0]["claim_diagnostics"]["last_success_at"],
        "2026-10-08T10:00:00Z"
    );
}

#[test]
fn claim_identity_rebase_preserves_current_disk_ownership() {
    use gwt::issue_monitor::IssueMonitorClaimIdentity;
    let mut observer = test_monitor(IssueMonitorConfig::default());
    let mut disk = IssueMonitorPrefs {
        enabled: true,
        claim_identities: vec![IssueMonitorClaimIdentity {
            issue_number: 42,
            claim_id: "current-claim".into(),
            owner: "host-a/user/1".into(),
        }],
        ..Default::default()
    };
    observer.rebase_gui_observer_prefs(&disk);
    assert_eq!(
        observer.prefs().claim_identities,
        disk.claim_identities,
        "an observer saved before acquisition must not erase the durable renewal identity"
    );
    disk.claim_identities[0].claim_id = "successor-claim".into();
    observer.rebase_daemon_driver_prefs(&disk);
    assert_eq!(observer.prefs().claim_identities, disk.claim_identities);
    disk.claim_identities.clear();
    observer.rebase_gui_observer_prefs(&disk);
    assert!(
        observer.prefs().claim_identities.is_empty(),
        "a stale observer must not resurrect an already released identity"
    );
}

/// Issue #5056: retention bypasses admission and never emits a second launch;
/// injected timestamps expose both update failure and cross-host collision.
#[test]
fn live_claim_renewal_retains_ttl_without_relaunch_and_reports_failures() {
    use gwt_github::{
        client::{ApiError, OwnerMutationError},
        issue_auto_claim::{renew_claim_mutation, ClaimAcquireOutcome, ClaimRenewOutcome},
    };
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(42, vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        claim_ttl_secs: 30,
        claim_heartbeat_secs: 300,
        ..Default::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-10-08T10:00:00Z");
    monitor.claim_next_launch_requests(&client, "host-a/user/1", "2026-10-08T10:00:00Z");
    let launches = monitor.take_pending_launch_requests();
    let identity = monitor.prefs().claim_identities[0].clone();
    monitor.set_update_drain(
        IssueMonitorUpdateDrainReason::Auto,
        "next-version",
        "2026-10-08T10:00:01Z",
    );
    assert_eq!(monitor.claim_heartbeat_interval_secs(), 10);
    assert!(monitor
        .claim_renewal_candidates("2026-10-08T10:00:09Z")
        .is_empty());
    let generations = [(42, "current-generation".to_string())]
        .into_iter()
        .collect();
    assert_eq!(
        monitor.prepare_claim_renewal_effects("2026-10-08T10:00:11Z", &Default::default()),
        0
    );
    assert_eq!(
        monitor.prepare_claim_renewal_effects("2026-10-08T10:00:11Z", &generations),
        1
    );
    let effect = monitor.pending_effects()[0].clone();
    let renewed = renew_claim_mutation(
        &client,
        IssueNumber(42),
        &identity.claim_id,
        &identity.owner,
        "2026-10-08T10:00:11Z",
        "2026-10-08T10:00:41Z",
    );
    assert!(matches!(&renewed, Ok(ClaimRenewOutcome::Renewed { .. })));
    monitor.record_claim_renewal_result(&effect.payload, &renewed, "2026-10-08T10:00:11Z");
    assert_eq!(monitor.take_pending_launch_requests(), launches);
    let foreign = ClaimComment {
        comment_id: None,
        claim_id: "foreign-attempt".into(),
        owner: "host-b/user/2".into(),
        issue_number: 42,
        status: ClaimStatus::Active,
        heartbeat_at: "2026-10-08T10:00:31Z".into(),
        expires_at: "2026-10-08T10:01:01Z".into(),
        launched_work_id: Some("work/issue-42".into()),
    };
    assert!(matches!(
        gwt_github::issue_auto_claim::acquire_claim(
            &client,
            IssueNumber(42),
            foreign.clone(),
            "2026-10-08T10:00:31Z"
        ),
        Ok(ClaimAcquireOutcome::Blocked(_))
    ));
    monitor.record_claim_renewal_result(
        &effect.payload,
        &Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
            "network unavailable".into(),
        ))),
        "2026-10-08T10:00:32Z",
    );
    let status = serde_json::to_value(monitor.agent_status_at("2026-10-08T10:00:32Z")).unwrap();
    let diagnostic = &status["inbox"][0]["claim_diagnostics"];
    assert_eq!(diagnostic["state"], "update_failed");
    assert!(diagnostic["last_failure"]
        .as_str()
        .unwrap()
        .contains("network unavailable"));
    assert_eq!(diagnostic["last_success_at"], "2026-10-08T10:00:11Z");
    monitor.record_claim_renewal_result(
        &effect.payload,
        &Ok(ClaimRenewOutcome::NotRenewed {
            reason: "another host is active".into(),
            conflicting_claims: vec![foreign],
        }),
        "2026-10-08T10:00:42Z",
    );
    let status = serde_json::to_value(monitor.agent_status_at("2026-10-08T10:00:42Z")).unwrap();
    assert_eq!(status["inbox"][0]["claim_diagnostics"]["state"], "conflict");
    assert_eq!(
        status["inbox"][0]["claim_diagnostics"]["concurrent_claims"][0]["owner"],
        "host-b/user/2"
    );
    assert_eq!(monitor.prefs().claim_identities, vec![identity]);
    assert_eq!(monitor.take_pending_launch_requests(), launches);
    let restored = test_monitor_with_prefs(IssueMonitorConfig::default(), monitor.prefs());
    assert_eq!(
        restored.prefs().claim_diagnostics,
        monitor.prefs().claim_diagnostics
    );
}

/// Issue #3683 AC-4: the exact shape observed on #3287 — two expired
/// pre-identity-migration claims (old owner format, still marked active) plus
/// one live current-format claim. While the live claim holds, the issue is
/// blocked; once it lapses the issue must recover instead of starving.
#[test]
fn issue_3287_expired_old_format_claims_recover_after_current_claim_lapses() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(
        3287,
        vec![
            claim_comment_with(
                11,
                "gwt-auto-improve:AkioJinsenji:9720:3287:2026-07-27T09:58:27Z",
                "AkioJinsenji:9720",
                3287,
                "2026-07-27T09:58:27Z",
                "2026-07-27T10:28:27Z",
            ),
            claim_comment_with(
                12,
                "gwt-auto-improve:AkioJinsenji:9720:3287:2026-07-28T02:10:00Z",
                "AkioJinsenji:9720",
                3287,
                "2026-07-28T02:10:00Z",
                "2026-07-28T02:40:00Z",
            ),
            claim_comment_with(
                13,
                "gwt-auto-improve:7bd80289-4c1c-4c57-9d3e-000000000001",
                "akiojin:41446",
                3287,
                "2026-08-19T04:16:23Z",
                "2026-08-19T04:46:23Z",
            ),
        ],
    ));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(
        &mut monitor,
        &[issue(3287, &["auto-improve"])],
        "2026-08-19T04:20:00Z",
    );

    let launches =
        monitor.claim_next_launch_requests(&client, "akiojin:41446", "2026-08-19T04:20:00Z");
    assert!(
        launches.is_empty(),
        "the live current-format claim still holds the issue"
    );
    let blocked = monitor.inbox_item(3287).expect("blocked item");
    assert_eq!(blocked.state, MonitorInboxState::BlockedByClaim);
    assert_eq!(
        blocked.blocked_by_owner.as_deref(),
        Some("akiojin:41446"),
        "the block must name the live claim, not an expired pre-migration one"
    );

    let launches =
        monitor.claim_next_launch_requests(&client, "akiojin:41446", "2026-08-19T04:47:00Z");
    assert_eq!(
        launches.len(),
        1,
        "expired claims (old and current format alike) must not starve the issue"
    );
    assert_eq!(launches[0].issue_number, 3287);
    assert_eq!(
        monitor.inbox_item(3287).expect("recovered item").state,
        MonitorInboxState::Launching
    );
}

/// Issue #3683 AC-2: pre-identity-migration claims are expired by protocol
/// (their TTL lapsed long before the owner format changed), so they must not
/// block a launch for the current owner at all.
#[test]
fn expired_pre_identity_migration_claims_do_not_block_launch() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(
        3287,
        vec![claim_comment_with(
            11,
            "gwt-auto-improve:AkioJinsenji:9720:3287:2026-07-27T09:58:27Z",
            "AkioJinsenji:9720",
            3287,
            "2026-07-27T09:58:27Z",
            "2026-07-27T10:28:27Z",
        )],
    ));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(
        &mut monitor,
        &[issue(3287, &["auto-improve"])],
        "2026-08-19T00:17:00Z",
    );

    let launches =
        monitor.claim_next_launch_requests(&client, "akiojin:41446", "2026-08-19T00:17:00Z");

    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].issue_number, 3287);
    assert_eq!(
        monitor.inbox_item(3287).expect("launching item").state,
        MonitorInboxState::Launching
    );
}

/// Issue #3683 AC-3: an operator release of a claim block is published through
/// the versioned failure-release machinery, so the driver holding the
/// in-memory `BlockedByClaim` row adopts it on its next prefs rebase and the
/// issue returns to the queue even while the foreign claim is still live.
#[test]
fn operator_release_of_a_claim_block_is_adopted_cross_process_and_requeues() {
    let mut daemon = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    let candidate = issue(42, &["bug"]);
    scan_queued_candidates(
        &mut daemon,
        std::slice::from_ref(&candidate),
        "2026-08-19T00:00:00Z",
    );
    assert!(daemon.record_blocked_by_claim(
        candidate,
        "AkioJinsenji:9720",
        // Far in the future: the expiry sweep must not release this hold on
        // its own; only the explicit operator release may.
        "2027-01-01T00:00:00Z",
        Some("gwt-queue:42:stale"),
    ));

    // The CLI process only sees the persisted prefs, never the daemon inbox.
    let mut cli = test_monitor_with_prefs(IssueMonitorConfig::default(), daemon.prefs());
    let outcome = cli.release_claim_block(
        42,
        "operator: stale claim from a pre-migration owner",
        "2026-08-19T00:10:00Z",
    );
    assert!(matches!(
        outcome,
        IssueMonitorRequeueOutcome::Requeued {
            stale_window_id: None,
            ..
        }
    ));

    daemon.rebase_daemon_driver_prefs(&cli.prefs());

    assert_eq!(
        daemon.inbox_item(42).expect("released item").state,
        MonitorInboxState::Queued
    );
    assert!(daemon.queued_issue_numbers().contains(&42));
    let row = daemon.agent_status_at("2026-08-19T00:10:00Z");
    let row = row.inbox.iter().find(|row| row.issue_number == 42).unwrap();
    assert_eq!(row.blocked_by_owner, None);
    assert_eq!(row.blocked_by_claim_id, None);
    assert_eq!(row.claim_expires_at, None);
    assert_eq!(row.exclusion_reason, None);
}

/// Issue #3683 AC-3: the release fails closed on anything a launch still owns,
/// mirroring `requeue_failed_issue` — releasing a claim out from under a live
/// launch would let a second agent claim the same issue.
#[test]
fn claim_block_release_refuses_while_a_launch_is_live() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(42, vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-06-23T10:01:00Z");
    let launches =
        monitor.claim_next_launch_requests(&client, "host-a/session-a", "2026-06-23T10:01:00Z");
    assert_eq!(launches.len(), 1, "the launch must be live for this test");

    let outcome = monitor.release_claim_block(42, "operator mistake", "2026-06-23T10:02:00Z");

    assert!(matches!(outcome, IssueMonitorRequeueOutcome::LaunchLive));
}

/// The stall must not be maskable by an unrelated per-issue error. In
/// production `last_error` was already occupied by a launch failure, so a
/// projection that only wrote to `last_error` would have stayed invisible.
#[test]
fn a_recorded_error_does_not_hide_the_scan_stall() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });
    monitor.record_scan_error("2026-07-27T10:00:00Z", "issue #2338: generation exists");

    let status = monitor.agent_status_at("2026-07-27T10:00:30Z");

    assert_eq!(
        status.last_error.as_deref(),
        Some("issue #2338: generation exists"),
        "the recorded error keeps its own surface"
    );
    assert!(
        status.scan_stall.is_some(),
        "the stall must have a field an existing error cannot occupy"
    );
}

/// Issue #4077 AC-1 / AC-5: the 02:08Z → 02:37Z incident.
///
/// A PM stop leaves the launch's `gwt-auto-improve-claim` comment Active on
/// GitHub. Every following acquire is refused by that stale claim, so the issue
/// sits `BlockedByClaim` until `claim_ttl_secs` (1800s) lapses — the 29 silent
/// minutes reported on the Issue. The stop has to release the claim it revoked.
#[test]
fn stop_releases_the_confirmed_github_claim_so_the_next_scan_can_reclaim() {
    let client = FakeIssueClient::new();
    client.seed(github_issue_number(42, vec![]));
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 1,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(&mut monitor, &[issue(42, &["bug"])], "2026-09-07T02:00:00Z");

    let launches = monitor.claim_next_launch_requests_with_active_cap(
        &client,
        "akiojin:77083",
        "2026-09-07T02:00:00Z",
        1,
    );
    assert_eq!(launches.len(), 1, "the first scan claims and launches #42");
    let claim_id = monitor.live_claim_id(42).expect("live claim id");

    let target = gwt::IssueMonitorStopTarget {
        issue_number: 42,
        claim_id: Some(claim_id.clone()),
        delivery_id: monitor.pending_launch_delivery_id(42),
        window_id: None,
    };
    let stopped = monitor.stop_only(&target, "PM recovery", "2026-09-07T02:08:00Z");
    assert!(
        matches!(stopped, gwt::IssueMonitorStopOutcome::Stopped { .. }),
        "stop must succeed on the exact live identity: {stopped:?}"
    );

    let planned = monitor
        .prefs()
        .pending_effects
        .into_iter()
        .find(|effect| {
            matches!(
                &effect.payload,
                gwt::IssueMonitorEffectPayload::ReleaseClaim {
                    issue_number,
                    claim_id: released,
                    owner,
                } if *issue_number == 42 && released == &claim_id && owner == "akiojin:77083"
            )
        })
        .expect("stop must plan the release of the claim it revoked");
    assert_eq!(planned.state, gwt::IssueMonitorEffectState::Prepared);

    // Executing the planned release is what unblocks the queue: without it the
    // next acquire is refused by our own stale claim for the full TTL.
    let released = gwt_github::issue_auto_claim::release_claim(
        &client,
        IssueNumber(42),
        &claim_id,
        "akiojin:77083",
    )
    .expect("release the planned claim");
    assert!(matches!(
        released,
        gwt_github::issue_auto_claim::ClaimReleaseOutcome::Released(_)
    ));

    let mut relaunch = test_monitor(IssueMonitorConfig {
        enabled: true,
        max_active: 1,
        ..IssueMonitorConfig::default()
    });
    relaunch.set_gui_connected(true);
    scan_queued_candidates(
        &mut relaunch,
        &[issue(42, &["bug"])],
        "2026-09-07T02:16:00Z",
    );
    let relaunched = relaunch.claim_next_launch_requests_with_active_cap(
        &client,
        "akiojin:77083",
        "2026-09-07T02:16:00Z",
        1,
    );
    assert_eq!(
        relaunched.len(),
        1,
        "the scan right after the stop must relaunch instead of waiting out the claim TTL"
    );
    assert_ne!(
        relaunch.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::BlockedByClaim
    );
}

/// Issue #4077 AC-1: a requeue reached without a preceding stop (the launch
/// failed on its own) releases the same claim. `launched_claims` is cleared the
/// moment the launch stops being live, so the release has to read a durable
/// identity rather than the live-launch accounting.
#[test]
fn requeue_releases_the_confirmed_github_claim_of_the_failed_launch() {
    let mut monitor = test_monitor_with_prefs(
        IssueMonitorConfig {
            enabled: true,
            max_active: 1,
            ..IssueMonitorConfig::default()
        },
        IssueMonitorPrefs {
            enabled: true,
            claim_identities: vec![gwt::IssueMonitorClaimIdentity {
                issue_number: 42,
                claim_id: "gwt-auto-improve:df524fc5".to_string(),
                owner: "akiojin:77083".to_string(),
            }],
            failed_issues: vec![IssueMonitorFailedIssue {
                issue_number: 42,
                message: "agent window closed without a PR".to_string(),
                window_id: Some("tab-1::agent-dead".to_string()),
            }],
            ..IssueMonitorPrefs::default()
        },
    );

    let outcome = monitor.requeue_failed_issue(42, "PM recovery", "2026-09-07T02:08:00Z");
    assert!(matches!(
        outcome,
        IssueMonitorRequeueOutcome::Requeued { .. }
    ));

    assert!(
        monitor
            .prefs()
            .pending_effects
            .iter()
            .any(|effect| matches!(
                &effect.payload,
                gwt::IssueMonitorEffectPayload::ReleaseClaim {
                    issue_number,
                    claim_id,
                    owner,
                } if *issue_number == 42
                    && claim_id == "gwt-auto-improve:df524fc5"
                    && owner == "akiojin:77083"
            )),
        "requeue must plan the release of the claim it released locally"
    );
}

/// Issue #4077 AC-2: a claim-blocked row has to say until when and by whom from
/// the same snapshot `issue.monitor.status` prints.
#[test]
fn status_inbox_reports_claim_expiry_and_exclusion_reason() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    let candidate = issue(42, &["bug"]);
    monitor.terminal_queue_push(&[candidate.number], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(candidate.clone());
    assert!(monitor.record_blocked_by_claim(
        candidate,
        "akiojin:77083",
        "2026-09-07T02:37:00Z",
        Some("gwt-auto-improve:df524fc5"),
    ));

    let status = monitor.agent_status();
    let row = status
        .inbox
        .iter()
        .find(|row| row.issue_number == 42)
        .expect("inbox row");

    assert_eq!(row.state, MonitorInboxState::BlockedByClaim);
    assert_eq!(row.blocked_by_owner.as_deref(), Some("akiojin:77083"));
    assert_eq!(
        row.claim_expires_at.as_deref(),
        Some("2026-09-07T02:37:00Z"),
        "the PM must read the deadline without opening GitHub"
    );
    assert_eq!(
        row.blocked_by_claim_id.as_deref(),
        Some("gwt-auto-improve:df524fc5")
    );
    assert_eq!(
        row.exclusion_reason.as_deref(),
        Some("blocked by claim gwt-auto-improve:df524fc5 owned by akiojin:77083 until 2026-09-07T02:37:00Z"),
        "the reason a row is held out of the queue belongs in the status projection"
    );
}

/// Issue #4077 AC-4: a foreign claim released before its TTL lapses must not
/// keep starving the issue. Terminalizing a claim comment moves the Issue's
/// `updated_at`, which every scan already reads, so the block is re-validated
/// on the next scan instead of at `claim_ttl_secs`.
#[test]
fn a_claim_block_is_revalidated_once_the_issue_changed_under_it() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        ..IssueMonitorConfig::default()
    });
    let mut candidate = issue(42, &["bug"]);
    candidate.updated_at = Some("2026-09-07T02:08:00Z".to_string());
    monitor.terminal_queue_push(&[candidate.number], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(candidate.clone());
    assert!(monitor.record_blocked_by_claim(
        candidate.clone(),
        "akiojin:77083",
        "2026-09-07T02:37:00Z",
        Some("gwt-auto-improve:df524fc5"),
    ));

    // Same generation: the block stands, exactly as it does today.
    assert!(monitor
        .requeue_expired_claim_blocks("2026-09-07T02:10:00Z")
        .is_empty());
    assert_eq!(
        monitor.inbox_item(42).expect("inbox item").state,
        MonitorInboxState::BlockedByClaim
    );

    // The foreign monitor released its claim: the comment edit moved the Issue.
    let mut refreshed = candidate;
    refreshed.updated_at = Some("2026-09-07T02:12:00Z".to_string());
    monitor.terminal_queue_push(&[refreshed.number], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(refreshed);

    assert_eq!(
        monitor.requeue_expired_claim_blocks("2026-09-07T02:13:00Z"),
        vec![42],
        "a changed Issue is fresh evidence the block may be stale"
    );
    let item = monitor.inbox_item(42).expect("inbox item");
    assert_eq!(item.state, MonitorInboxState::Queued);
    assert_eq!(item.blocked_by_claim_id, None);
    assert_eq!(item.claim_expires_at, None);
}

/// Build the 2026-08-17 blackout shape: an enabled monitor holding failed work
/// and running nothing at all.
fn blacked_out_monitor() -> IssueMonitorState {
    let mut monitor = test_monitor_with_prefs(
        IssueMonitorConfig {
            poll_interval_secs: 10,
            ..IssueMonitorConfig::default()
        },
        IssueMonitorPrefs {
            enabled: true,
            failed_issues: vec![IssueMonitorFailedIssue {
                issue_number: 42,
                message: "an execution generation already exists for issue #42".to_string(),
                window_id: None,
            }],
            ..IssueMonitorPrefs::default()
        },
    );
    // Every launch path is gated on an attached GUI, so the outage is only
    // meaningful when one is there to launch through.
    monitor.set_gui_connected(true);
    monitor
}

/// A raised update drain (#4037) holds admission on purpose: the fleet is meant
/// to be at zero agents until the staged update applies. The same is true of a
/// provider quota hold. Both landed on develop after the blackout check was
/// written, and both look identical to the outage from the inside — enabled,
/// GUI attached, backlog runnable, nothing running — so without this the field
/// fires on every routine drain and readers learn to skip it.
#[test]
fn a_deliberate_launch_hold_is_not_a_blackout() {
    let mut monitor = blacked_out_monitor();
    monitor.set_update_drain(
        IssueMonitorUpdateDrainReason::Manual,
        "9.91.0",
        "2026-08-17T00:00:00Z",
    );
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");

    assert_eq!(
        monitor
            .agent_status_at("2026-08-17T01:00:00Z")
            .agent_blackout,
        None,
        "a drained fleet is idle by instruction, not by outage"
    );

    // Clearing the drain re-arms the check: the onset starts at the first scan
    // that sees a fleet which could be launching and is not.
    monitor.clear_update_drain();
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T01:00:00Z");

    assert!(
        monitor
            .agent_status_at("2026-08-17T02:00:00Z")
            .agent_blackout
            .is_some(),
        "once admission reopens, a fleet that still runs nothing is an outage"
    );
}

/// A detached GUI cannot launch anything by design — the ordinary state
/// whenever the app is closed. An outage raised for it would fire nightly.
#[test]
fn a_detached_gui_is_not_a_blackout() {
    let mut monitor = blacked_out_monitor();
    monitor.set_gui_connected(false);
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");

    assert_eq!(
        monitor
            .agent_status_at("2026-08-17T01:00:00Z")
            .agent_blackout,
        None,
    );
}

/// Issue #3628 AC-5: the blackout itself. Nine issues fell to `agent_failed`,
/// zero agents ran, and every escalation surface stayed empty — `needs_human`
/// had nothing in it, so the operator had no signal that the fleet was down.
#[test]
fn agent_status_at_escalates_a_fleet_with_no_agent_running() {
    let mut monitor = blacked_out_monitor();
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");

    assert_eq!(
        monitor
            .agent_status_at("2026-08-17T00:00:29Z")
            .agent_blackout,
        None,
        "a fleet inside the blackout window is not yet escalated"
    );

    let escalated = monitor.agent_status_at("2026-08-17T00:00:30Z");
    assert!(
        escalated
            .agent_blackout
            .as_deref()
            .is_some_and(|reason| reason.contains("2026-08-17T00:00:00Z")),
        "the blackout must name when the fleet went to zero: {:?}",
        escalated.agent_blackout
    );
    assert!(
        escalated.needs_human.is_empty(),
        "the blackout is a fleet fact and must not be faked onto an issue"
    );
}

/// The clock is "how long has the fleet been at zero", not "how long since the
/// last scan". A recovered agent must clear it, or the escalation outlives the
/// outage it reports.
#[test]
fn a_running_agent_clears_the_blackout_clock() {
    let mut monitor = blacked_out_monitor();
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");
    assert!(monitor
        .agent_status_at("2026-08-17T00:01:00Z")
        .agent_blackout
        .is_some());

    monitor.complete_active_launch(42, "tab-1::agent-1");
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:01:10Z");
    assert_eq!(
        monitor
            .agent_status_at("2026-08-17T00:02:00Z")
            .agent_blackout,
        None,
        "a running agent means the fleet is not down"
    );
}

/// An idle monitor with nothing to run is not a blackout. Flagging it would
/// train readers to ignore the field.
#[test]
fn an_empty_backlog_is_not_a_blackout() {
    let mut monitor = test_monitor(IssueMonitorConfig {
        enabled: true,
        poll_interval_secs: 10,
        ..IssueMonitorConfig::default()
    });
    monitor.set_gui_connected(true);
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");

    assert_eq!(
        monitor
            .agent_status_at("2026-08-17T01:00:00Z")
            .agent_blackout,
        None,
    );
}

/// A disabled monitor runs nothing on purpose.
#[test]
fn a_disabled_monitor_never_reports_a_blackout() {
    let mut monitor = blacked_out_monitor();
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");
    monitor.set_enabled(false);

    assert_eq!(
        monitor
            .agent_status_at("2026-08-17T01:00:00Z")
            .agent_blackout,
        None,
    );
}

/// Issue #3616: work deliberately parked until a provider quota resets is
/// waiting, not stranded. A blackout raised for it would fire on every rate
/// limit and be tuned out before the real outage arrived.
#[test]
fn work_parked_until_a_quota_reset_is_not_a_blackout() {
    let mut monitor = test_monitor_with_prefs(
        IssueMonitorConfig {
            poll_interval_secs: 10,
            ..IssueMonitorConfig::default()
        },
        IssueMonitorPrefs {
            enabled: true,
            autonomous_records: vec![AutonomousIssueRecord {
                issue_number: 42,
                retry_not_before: Some("2026-08-18T00:00:00Z".to_string()),
                retry_hold_reason: Some("provider usage limit".to_string()),
                ..AutonomousIssueRecord::new(42)
            }],
            ..IssueMonitorPrefs::default()
        },
    );
    monitor.set_gui_connected(true);
    monitor.terminal_queue_push(&[42], "test", "2026-08-01T00:00:00Z");
    monitor.record_candidate(issue(42, &["auto-improve"]));
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");

    assert_eq!(
        monitor
            .agent_status_at("2026-08-17T01:00:00Z")
            .agent_blackout,
        None,
        "a queue held behind a future retry floor is parked, not blacked out"
    );
}

/// The onset has to survive the process that observed it. The question "has
/// the fleet been down for a while?" is asked precisely when the driver that
/// watched it go down is gone.
#[test]
fn the_blackout_onset_survives_a_prefs_roundtrip() {
    let mut monitor = blacked_out_monitor();
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");

    let prefs = monitor.prefs();
    assert_eq!(
        prefs.agent_blackout_since.as_deref(),
        Some("2026-08-17T00:00:00Z")
    );

    let restored = test_monitor_with_prefs(
        IssueMonitorConfig {
            poll_interval_secs: 10,
            ..IssueMonitorConfig::default()
        },
        prefs,
    );
    assert!(
        restored
            .agent_status_at("2026-08-17T00:01:00Z")
            .agent_blackout
            .is_some(),
        "a reader holding only the prefs file must still see the outage"
    );
}

/// The blackout must not be maskable by an unrelated per-issue error. In the
/// incident `last_error` already carried a launch failure, which is exactly how
/// a projection onto that field would have stayed invisible.
#[test]
fn a_recorded_error_does_not_hide_the_agent_blackout() {
    let mut monitor = blacked_out_monitor();
    scan_queued_candidates(&mut monitor, &[], "2026-08-17T00:00:00Z");
    monitor.record_scan_error("2026-08-17T00:01:00Z", "issue #2338: generation exists");

    let status = monitor.agent_status_at("2026-08-17T00:02:00Z");

    assert_eq!(
        status.last_error.as_deref(),
        Some("issue #2338: generation exists"),
        "the recorded error keeps its own surface"
    );
    assert!(
        status.agent_blackout.is_some(),
        "the blackout must have a field an existing error cannot occupy"
    );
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

/// Issue #7181: optional real-runner scheduler soak. This exercises isolated
/// state without GitHub claims or agent launches; it does not measure the live
/// Monitor's launch_failed events and cannot establish AC-3 on its own.
#[test]
#[ignore = "requires an unhealthy installed Hermes runner and one real hour"]
fn issue_7181_unhealthy_installed_hermes_one_hour_soak() {
    use std::{io::Write, time::Duration};

    let log_path = std::env::var_os("GWT_ISSUE_7181_SOAK_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/issue-7181-soak.jsonl")
        });
    assert!(log_path.is_absolute(), "soak log path must be absolute");
    fs::create_dir_all(log_path.parent().unwrap()).unwrap();
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .unwrap();
    let run_id = uuid::Uuid::new_v4().to_string();
    let mut record = |event: serde_json::Value| {
        writeln!(log, "{event}").unwrap();
        log.flush().unwrap();
    };
    let temp = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
    let root = temp.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    let mut prefs = IssueMonitorPrefs {
        enabled: true,
        agent_roster: Some(
            serde_json::from_value(serde_json::json!({
                "schema_version": 1, "revision": 1,
                "members": [
                    {"agent_member_id":"soak-hermes", "agent_id":"hermes", "name":"Hermes", "enabled":true, "created_at":"2026-11-13T00:00:00Z"},
                    {"agent_member_id":"soak-codex", "agent_id":"codex", "name":"Codex", "enabled":true, "created_at":"2026-11-13T00:00:00Z"}
                ]
            }))
            .unwrap(),
        ),
        ..IssueMonitorPrefs::default()
    };
    prefs.set_launch_profile_pool(
        [("hermes", "soak-hermes"), ("codex", "soak-codex")]
            .into_iter()
            .map(|(agent, member)| {
                serde_json::from_value(serde_json::json!({
                    "agent_id":agent, "agent_member_id":member,
                    "version":"installed", "skip_permissions":true
                }))
                .unwrap()
            })
            .collect(),
    );
    let prefs_path = gwt::issue_monitor::issue_monitor_prefs_path_for_repo_path(&root);
    save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
    let runner = which::which("hermes").expect("installed Hermes must resolve");
    let started = std::time::Instant::now();
    record(serde_json::json!({
        "event":"start", "run_id":run_id, "at":gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        "runner":runner, "duration_secs":3600,
        "mode":"isolated_scheduler_real_installed_runner"
    }));
    let mut samples = 0_u64;
    loop {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Hermes)
            .working_dir(&root)
            .build();
        config.command = runner.to_string_lossy().into_owned();
        let failure = gwt_agent::resolve_host_runner_health_checked(&mut config)
            .expect_err("Hermes must remain unhealthy for the entire observation");
        assert!(failure.contains("installed runner failed its health check"));

        let mut monitor = test_monitor_with_prefs(IssueMonitorConfig::default(), prefs.clone());
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(&[41], "soak", &now);
        monitor.record_candidate(issue(41, &["bug"]));
        monitor.synchronize_agent_issue_schedule(&root).unwrap();
        assert_eq!(monitor.scheduled_agent_member_id(41), Some("soak-codex"));
        assert_eq!(monitor.agent_schedule_launch_exclusion(41), None);

        // An explicit stale Hermes reservation must also fail closed.
        let mut pinned = monitor.prefs();
        let reservation = &mut pinned.agent_issue_schedule.reservations[0];
        reservation.agent_member_id = "soak-hermes".into();
        reservation.reason = gwt::issue_monitor::AgentScheduleReason::AssignedByYou;
        let mut pinned = test_monitor_with_prefs(IssueMonitorConfig::default(), pinned);
        pinned.set_gui_connected(true);
        pinned.record_candidate(issue(41, &["bug"]));
        pinned.synchronize_agent_issue_schedule(&root).unwrap();
        assert!(pinned.agent_schedule_launch_exclusion(41).is_some());
        assert!(pinned.next_launch_request(&now).is_none());

        // Preserve the operator's healthy target across a different failure.
        let mut reassigned = monitor.prefs();
        reassigned.agent_issue_schedule.reservations[0].reason =
            gwt::issue_monitor::AgentScheduleReason::AssignedByYou;
        let mut retry = test_monitor_with_prefs(IssueMonitorConfig::default(), reassigned);
        retry.set_gui_connected(true);
        retry.record_candidate(issue(41, &["bug"]));
        assert_eq!(retry.next_launch_request(&now).unwrap().issue_number, 41);
        retry.record_launch_failed(41, "Issues startup timed out after 180s");
        assert!(matches!(
            retry.requeue_failed_issue(41, "retry unrelated startup failure", &now),
            IssueMonitorRequeueOutcome::Requeued { .. }
        ));
        retry.synchronize_agent_issue_schedule(&root).unwrap();
        assert_eq!(retry.scheduled_agent_member_id(41), Some("soak-codex"));
        assert_eq!(retry.agent_schedule_launch_exclusion(41), None);
        assert_eq!(retry.next_launch_request(&now).unwrap().issue_number, 41);
        assert_eq!(monitor.next_launch_request(&now).unwrap().issue_number, 41);
        samples += 1;
        record(serde_json::json!({
            "event":"sample", "run_id":run_id, "at":gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            "elapsed_secs":started.elapsed().as_secs(), "sample":samples,
            "hermes_health":"failed", "new_member":"soak-codex",
            "retry_member":"soak-codex", "pinned_hermes":"excluded"
        }));
        // test-hygiene: allow-wall-clock-deadline This optional scheduler soak deliberately observes the installed unhealthy runner for one real hour; live Monitor AC-3 needs separate evidence.
        if started.elapsed() >= Duration::from_secs(3600) {
            break;
        }
        std::thread::sleep(
            Duration::from_secs(60)
                .min(Duration::from_secs(3600).saturating_sub(started.elapsed())),
        );
    }
    record(serde_json::json!({
        "event":"end", "run_id":run_id, "at":gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        "elapsed_secs":started.elapsed().as_secs(), "samples":samples,
        "result":"pass"
    }));
}
