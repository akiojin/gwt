//! Issue #8630: exercise review, CI and merge readback through a mock gh.
//! Repository automation owns the merge. Neither scan may mutate it.
//!
//! PATH + mock env are process-global; hold the shared environment lock.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use gwt::issue_monitor_worker::try_advance_autonomous_in_flight;
use gwt::{
    AutonomousPhase, IssueMonitorConfig, IssueMonitorIssue, IssueMonitorIssueState,
    IssueMonitorPrefs, IssueMonitorState, MonitorInboxState,
};

const BODY: &str = "## Acceptance Criteria\n- [ ] AC-1: returns 200\n";
const SHA: &str = "abc123";

/// A mock `gh` answering exactly the calls the autonomous loop makes, recording
/// the irreversible `pr merge --auto` invocation to `$GWT_MOCK_GH_LOG`.
///
/// Live-verified SHA semantics (real GitHub, squash merge): `headRefOid` is the
/// head tip that was merged (== reviewed SHA when HEAD did not advance) and is
/// what the layer-4 check compares; `mergeCommit.oid` is a NEW commit (presence
/// = merged), so it is intentionally a different value here.
const MOCK_GH: &str = r#"#!/bin/sh
all="$*"
case "$all" in
  *api*"/protection"*)
    echo '{"required_status_checks":{"contexts":["build"]},"restrictions":null,"allow_force_pushes":{"enabled":false}}' ;;
  *"pr view"*state,headRefOid,autoMergeRequest,mergeCommit*)
    echo '{"state":"OPEN","headRefOid":"abc123","autoMergeRequest":null,"mergeCommit":null}' ;;
  *"pr view"*statusCheckRollup,headRefOid,state,mergeable,mergeStateStatus*)
    echo '{"statusCheckRollup":[{"name":"build","status":"COMPLETED","conclusion":"SUCCESS"}],"headRefOid":"abc123","state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN"}' ;;
  *"pr view"*headRefOid*)         echo '{"headRefOid":"abc123"}' ;;
  *"pr view"*mergeStateStatus*)   echo '{"state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN"}' ;;
  *"pr view"*statusCheckRollup*)  echo '{"statusCheckRollup":[{"name":"build","status":"COMPLETED","conclusion":"SUCCESS"}]}' ;;
  *"pr view"*mergeCommit*)        echo '{"mergeCommit":{"oid":"squashcommit999"}}' ;;
  *"pr diff"*)                    echo 'diff --git a/x b/x' ;;
  *"pr list"*)                   echo '[{"number":7}]' ;;
  *"pr merge"*) echo "MERGE $all" >> "$GWT_MOCK_GH_LOG" ;;
  *) : ;;
esac
exit 0
"#;

fn auto_issue() -> IssueMonitorIssue {
    IssueMonitorIssue {
        author_login: None,
        number: 42,
        title: "Issue 42".to_string(),
        labels: vec!["auto-merge".to_string()],
        state: IssueMonitorIssueState::Open,
        body: Some(BODY.to_string()),
        url: None,
        readiness: gwt::IssueMonitorReadiness::NotApplicable,
        updated_at: Some("2026-06-29T00:00:00Z".to_string()),
    }
}

fn reviewed_monitor() -> IssueMonitorState {
    let mut monitor = test_monitor_with_prefs(
        IssueMonitorConfig::default(),
        IssueMonitorPrefs {
            enabled: true,
            autonomous_mode: true,
            ..IssueMonitorPrefs::default()
        },
    );
    monitor.terminal_queue_push(&[42], "operator", "2026-06-29T00:00:00Z");
    gwt::scan_issue_monitor_candidates(&mut monitor, &[auto_issue()], "2026-06-29T00:00:00Z");
    monitor.capture_acceptance_snapshot(
        42,
        gwt::issue_monitor_gate::classify_acceptance_criteria(BODY).snapshot(),
    );
    monitor.begin_review(42, 7, SHA);
    monitor.record_review_verdict(42, true);
    monitor
}

fn init_repo_with_default_branch(repo: &Path) {
    let init = gwt_core::process::hidden_command("git")
        .args(["init", "-q", "-b", "main"])
        .arg(repo)
        .output()
        .expect("git init");
    assert!(
        init.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let origin_head = gwt_core::process::hidden_command("git")
        .args([
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ])
        .current_dir(repo)
        .output()
        .expect("set origin HEAD");
    assert!(
        origin_head.status.success(),
        "git symbolic-ref failed: {}",
        String::from_utf8_lossy(&origin_head.stderr)
    );
}

#[test]
fn autonomous_merge_pipeline_executes_through_mock_gh() {
    let tmp = std::env::temp_dir().join(format!("gwt-mockgh-{}", std::process::id()));
    let bin = tmp.join("bin");
    fs::create_dir_all(&bin).expect("mkdir mock bin");
    let gh = bin.join("gh");
    fs::write(&gh, MOCK_GH).expect("write mock gh");
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).expect("chmod mock gh");
    let merge_log = tmp.join("merge.log");
    let repo = tmp.join("repo");
    init_repo_with_default_branch(&repo);

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let _path = gwt_core::test_support::ScopedEnvOverride::set(
        "PATH",
        format!("{}:{}", bin.display(), orig_path),
    );
    let _log = gwt_core::test_support::ScopedEnvOverride::set("GWT_MOCK_GH_LOG", &merge_log);
    // Issue #3675: mark the mock as installed so the unsandboxed-gh spawn
    // guard lets the pipeline's gh spawns through.
    let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");

    let now = "2026-06-29T00:10:00Z";
    let issues = [auto_issue()];

    // Full pass → the real merge_pr_auto executes against the (mock) gh
    // subprocess → layer-4 (reviewed == headRefOid) holds → delivery completion.
    let _ = fs::remove_file(&merge_log);
    let mut monitor = reviewed_monitor();

    // Tick 1: a successful review starts the merge watch.
    let degradations =
        try_advance_autonomous_in_flight(&mut monitor, &issues, "test/repo", &repo, b"secret", now)
            .expect("gate scan succeeds");
    assert!(
        degradations.is_empty(),
        "every readback must actually succeed here: {degradations:?}"
    );
    assert_eq!(
        monitor.autonomous_record(42).map(|r| r.phase),
        Some(AutonomousPhase::Delivering),
        "gate pass starts observation without an arm request",
    );
    assert!(
        fs::read_to_string(&merge_log)
            .unwrap_or_default()
            .is_empty(),
        "the proposal-only scan must not invoke the remote merge adapter",
    );
    assert!(monitor.pending_effects().is_empty());

    // Tick 2: Delivering → real merge-commit fetch (merged) + headRefOid==reviewed
    // completes the delivery. The ordinary Issue is still Open, so it returns
    // to the queue in a fresh session instead of becoming terminal.
    let degradations =
        try_advance_autonomous_in_flight(&mut monitor, &issues, "test/repo", &repo, b"secret", now)
            .expect("delivery scan succeeds");
    assert!(
        degradations.is_empty(),
        "every readback must actually succeed here: {degradations:?}"
    );
    assert!(fs::read_to_string(&merge_log)
        .unwrap_or_default()
        .is_empty());
    assert!(
        monitor.autonomous_record(42).is_none(),
        "merged head (headRefOid) == reviewed_sha ⇒ delivery record cleared",
    );
    assert_eq!(
        monitor.inbox_item(42).map(|i| i.state),
        Some(MonitorInboxState::Queued),
    );
    assert_eq!(monitor.queued_issue_numbers(), vec![42]);
    assert_eq!(
        monitor.prefs().queued_launch_session_strategies.get(&42),
        Some(&gwt::IssueMonitorLaunchSessionStrategy::FreshRequired),
    );

    cleanup(&tmp);
}

fn cleanup(tmp: &Path) {
    let _ = fs::remove_dir_all(tmp);
}

// These lifecycle fixtures model an ordinary repository with resolved provenance.
fn test_monitor_with_prefs(
    config: gwt::IssueMonitorConfig,
    prefs: gwt::IssueMonitorPrefs,
) -> gwt::IssueMonitorState {
    let mut monitor = gwt::IssueMonitorState::with_prefs(config, prefs);
    monitor.set_source_repository(Some(("example", "repo")));
    monitor
}
