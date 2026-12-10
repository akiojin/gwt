//! Phase 70 T-IDX-388/389 (Issue #3264): single batch search + typed search
//! contract.
//!
//! AS-2 / SC-043: a default 8-scope search must use one runner tree, one
//! model load, and one query encode — no per-scope process fan-out. FR-387:
//! healthy-but-stale scopes surface `stale_scopes` + `refresh_queued` on the
//! success payload. FR-388: missing / corrupt scopes that do not repair
//! within the wait window return a typed retryable `INDEX_NOT_READY`
//! failure (exit code 75), never a silent empty success.
//!
//! Phase 70d T-IDX-416/417 (SPEC #1939, bundled-required by SPEC #3170
//! FR-097): a NON-blocking search (`auto_build = false`, the GUI/Knowledge
//! Bridge path) on a missing / corrupt scope must queue exactly one
//! host-coordinated repair before returning the prompt typed
//! `INDEX_NOT_READY`, and concurrent callers must coalesce into a single
//! repair admission. Stale verified-result behavior stays unchanged.

#![cfg(unix)]

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use gwt::index_search::{IndexSearchError, INDEX_NOT_READY_EXIT_CODE};
use gwt::protocol::{IndexSearchMatchMode, IndexSearchScope, IndexSearchTarget};
use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

fn env_lock() -> &'static gwt_core::test_support::EnvLock {
    gwt_core::test_support::env_lock()
}

struct SearchFixture {
    _tmp: tempfile::TempDir,
    _home: ScopedGwtHome,
    _log_env: ScopedEnvOverride,
    _payload_env: ScopedEnvOverride,
    _release_env: ScopedEnvOverride,
    _descendant_env: ScopedEnvOverride,
    _coordinator_env: ScopedEnvOverride,
    repo: std::path::PathBuf,
    runner_log: std::path::PathBuf,
    /// Creating this file unblocks a fixture whose fake runner parks on a
    /// rebuild action (see `setup_search_fixture_with_blocking_rebuild`).
    release: std::path::PathBuf,
    /// Pid file written by the deadline-tree fake runner's descendant.
    descendant: std::path::PathBuf,
}

/// Fake runner script: records each invocation and answers with the
/// configured payload (also satisfies the runtime probes).
///
/// `GWT_FAKE_RUNNER_STARTUP_DELAY` (Issue #4033) makes every invocation cost
/// what it would on a saturated runner, so a test that depends on real
/// subprocess work fitting inside a budget can reproduce that host on demand
/// instead of waiting for a bad CI day.
const FAKE_RUNNER_PASSTHROUGH: &str = "#!/bin/sh\n\
if [ -n \"$GWT_FAKE_RUNNER_STARTUP_DELAY\" ]; then sleep \"$GWT_FAKE_RUNNER_STARTUP_DELAY\"; fi\n\
echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
printf '%s\\n' \"$GWT_FAKE_RUNNER_PAYLOAD\"\n";

/// Fake runner script that additionally parks any `index-issues` rebuild
/// until the release file exists, so concurrent repair admissions stay
/// observable while the first coordinated job is still in flight.
///
/// Issue #4247: the parked rebuild holds the host heavy lease, so it keeps
/// the real runner's FR-389 yield contract. When an interactive search is
/// pending on that lease it answers `yielded` (logged as a `yielded` line);
/// the job owner hands the lease over and re-invokes the runner under the
/// same admission. Without this, a search arriving behind the parked
/// rebuild waited out its admission deadline instead of being served.
const FAKE_RUNNER_BLOCKING_ISSUE_REBUILD: &str = "#!/bin/sh\n\
echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
case \"$*\" in\n\
  *\"--action index-issues\"*)\n\
    while [ ! -f \"$GWT_FAKE_RUNNER_RELEASE\" ]; do\n\
      if grep -qs '\"priority\": *\"interactive-search\"' \
\"$GWT_FAKE_RUNNER_COORDINATOR\"/heavy.pending/*.json; then\n\
        echo yielded >> \"$GWT_FAKE_RUNNER_LOG\"\n\
        printf '%s\\n' '{\"ok\": true, \"yielded\": true}'\n\
        exit 0\n\
      fi\n\
      sleep 0.05\n\
    done\n\
    ;;\n\
esac\n\
printf '%s\\n' \"$GWT_FAKE_RUNNER_PAYLOAD\"\n";

/// Fake runner whose `search-multi` attempt terminates without a structured
/// payload: stderr noise, non-JSON stdout, non-zero exit (T-IDX-418
/// unstructured transport case). Non-search actions (runtime provisioning
/// probes, pip) keep succeeding so only the search attempt is at fault.
const FAKE_RUNNER_UNSTRUCTURED_FAILURE: &str = "#!/bin/sh\n\
echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
case \"$*\" in\n\
  *\"--action search-multi\"*)\n\
    echo 'model warmup 42%' >&2\n\
    echo 'this is not a structured payload'\n\
    exit 3\n\
    ;;\n\
esac\n\
printf '%s\\n' \"$GWT_FAKE_RUNNER_PAYLOAD\"\n";

/// Fake runner whose `search-multi` attempt fails with a structured stdout
/// diagnostic while stderr still carries progress noise (T-IDX-418
/// structured-output precedence). Non-search actions keep succeeding.
const FAKE_RUNNER_STRUCTURED_FAILURE: &str = "#!/bin/sh\n\
echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
case \"$*\" in\n\
  *\"--action search-multi\"*)\n\
    echo 'loading model 42%' >&2\n\
    printf '%s\\n' '{\"ok\": false, \"error_code\": \"SEARCH_FAILED\", \"retryable\": false, \"error\": \"issues query failed: bad hnsw segment\", \"affected_scopes\": [\"issues\"]}'\n\
    exit 2\n\
    ;;\n\
esac\n\
printf '%s\\n' \"$GWT_FAKE_RUNNER_PAYLOAD\"\n";

/// Action-aware runner for the explicit-v2 repair lifecycle. The first
/// search reports the Python runner's top-level typed NotReady payload, the
/// queued file rebuild releases the fixture, status exposes a healthy
/// previous View while repair remains required, and the final search serves
/// that fallback. This is deliberately different from the passthrough
/// fixture: it proves the Rust caller joins repair instead of returning the
/// runner's first typed error immediately.
const FAKE_RUNNER_V2_NOT_READY_THEN_FALLBACK: &str = "#!/bin/sh\n\
echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
case \"$*\" in\n\
  *\"--action search-multi\"*)\n\
    case \"$*\" in *\"--file-index-protocol v2\"*) ;; *) exit 91 ;; esac\n\
    if [ -f \"$GWT_FAKE_RUNNER_RELEASE\" ]; then\n\
      printf '%s\\n' '{\"ok\":true,\"scopes\":{\"files\":{\"state\":\"stale\",\"fallback_source\":\"previous\"},\"files-docs\":{\"state\":\"stale\",\"fallback_source\":\"previous\"}},\"scope_results\":{\"files\":{\"results\":[]},\"files-docs\":{\"results\":[]}},\"stale_scopes\":[\"files\",\"files-docs\"]}'\n\
    else\n\
      printf '%s\\n' '{\"ok\":false,\"error_code\":\"INDEX_NOT_READY\",\"retryable\":true,\"retry_after_ms\":25,\"waited_ms\":0,\"affected_scopes\":[\"files\",\"files-docs\"],\"error\":\"file index v2 has no compatible readable corpus\"}'\n\
      exit 75\n\
    fi\n\
    ;;\n\
  *\"--action index-files\"*)\n\
    case \"$*\" in *\"--file-index-protocol v2\"*) ;; *) exit 92 ;; esac\n\
    touch \"$GWT_FAKE_RUNNER_RELEASE\"\n\
    printf '%s\\n' '{\"ok\":true}'\n\
    ;;\n\
  *\"--action status\"*)\n\
    case \"$*\" in *\"--file-index-protocol v2\"*) ;; *) exit 93 ;; esac\n\
    if [ -f \"$GWT_FAKE_RUNNER_RELEASE\" ]; then\n\
      printf '%s\\n' '{\"ok\":true,\"status\":{\"files\":{\"healthy\":true,\"repair_required\":true,\"fallback_source\":\"previous\"},\"files-docs\":{\"healthy\":true,\"repair_required\":true,\"fallback_source\":\"previous\"}}}'\n\
    else\n\
      printf '%s\\n' '{\"ok\":true,\"status\":{\"files\":{\"healthy\":false,\"repair_required\":true},\"files-docs\":{\"healthy\":false,\"repair_required\":true}}}'\n\
    fi\n\
    ;;\n\
  *) printf '%s\\n' '{\"ok\":true}' ;;\n\
esac\n";

/// Fake runner whose `search-multi` attempt spawns a descendant, records its
/// pid, then outlives any reasonable deadline (T-IDX-418 deadline + tree
/// reaping case). Non-search actions answer instantly with the payload.
// The descendant fork and its pid file come first: the deadline reaper races
// this script's cold start, and a reap that lands before the pid file exists
// starves `wait_for_pid_file` (observed as a 1-in-3 flake under load).
const FAKE_RUNNER_DEADLINE_TREE: &str = "#!/bin/sh\n\
case \"$*\" in\n\
  *\"--action search-multi\"*)\n\
    sleep 60 &\n\
    echo $! > \"$GWT_FAKE_RUNNER_DESCENDANT\"\n\
    echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
    sleep 20\n\
    ;;\n\
  *)\n\
    echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
    ;;\n\
esac\n\
printf '%s\\n' \"$GWT_FAKE_RUNNER_PAYLOAD\"\n";

/// Fake runner that snapshots the host-wide heavy ticket while it runs
/// (SPEC #1939 Phase 71 FR-417). The runner *is* the model-loading process,
/// so reading the ticket from inside it is the only way to prove the query
/// encode was admitted rather than run unadmitted.
const FAKE_RUNNER_RECORDS_HEAVY_TICKET: &str = "#!/bin/sh\n\
echo \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\n\
case \"$*\" in\n\
  *\"--action search-multi\"*)\n\
    cat \"$GWT_FAKE_RUNNER_COORDINATOR/heavy.ticket.json\" \
> \"$GWT_FAKE_RUNNER_TICKET\" 2>/dev/null || : ;;\n\
esac\n\
printf '%s\\n' \"$GWT_FAKE_RUNNER_PAYLOAD\"\n";

fn setup_search_fixture(payload: &str) -> SearchFixture {
    setup_search_fixture_with_script(payload, FAKE_RUNNER_PASSTHROUGH)
}

fn setup_search_fixture_with_blocking_rebuild(payload: &str) -> SearchFixture {
    setup_search_fixture_with_script(payload, FAKE_RUNNER_BLOCKING_ISSUE_REBUILD)
}

fn setup_search_fixture_with_script(payload: &str, script: &str) -> SearchFixture {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let home_env = ScopedGwtHome::set(&home);

    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    add_origin(&repo, "https://github.com/example/project.git");
    commit_file(&repo, "README.md", "# repo\n");

    let runner_log = tmp.path().join("runner-log.txt");
    let release = tmp.path().join("runner-release.marker");
    let descendant = tmp.path().join("runner-descendant.pid");
    let log_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_LOG", &runner_log);
    let payload_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_PAYLOAD", payload);
    let release_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_RELEASE", &release);
    let descendant_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_DESCENDANT", &descendant);
    // The fixture home is pinned for this thread only and a child process does
    // not receive it, so the fake runner is told where the coordinator keeps
    // its state instead of deriving that from its own HOME.
    let coordinator_env = ScopedEnvOverride::set(
        "GWT_FAKE_RUNNER_COORDINATOR",
        gwt_core::index_coordinator::coordinator_root(),
    );

    let python = gwt_core::runtime::project_index_python_path();
    fs::create_dir_all(python.parent().expect("python parent")).expect("create venv dir");
    fs::write(&python, script).expect("write fake python");
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    SearchFixture {
        _tmp: tmp,
        _home: home_env,
        _log_env: log_env,
        _payload_env: payload_env,
        _release_env: release_env,
        _descendant_env: descendant_env,
        _coordinator_env: coordinator_env,
        repo,
        runner_log,
        release,
        descendant,
    }
}

fn search_invocations(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("--action search"))
        .map(str::to_string)
        .collect()
}

/// Runner invocations for one rebuild action (e.g. `--action index-issues`).
fn rebuild_invocations(log: &Path, action_marker: &str) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains(action_marker))
        .map(str::to_string)
        .collect()
}

/// How often a fixture re-reads a condition that has no notification. Each
/// loop carries its own bound; no verdict depends on this value.
// test-hygiene: allow-short-duration Polling interval inside bounded loops; the observed condition decides.
const POLL: Duration = Duration::from_millis(10);

/// Poll the runner log until at least `minimum` invocations of the rebuild
/// action appear; the queued repair runs on a detached coordinator thread,
/// so the log is the only observable completion signal.
fn wait_for_rebuild_invocations(
    log: &Path,
    action_marker: &str,
    minimum: usize,
    deadline: Duration,
) -> Vec<String> {
    let started = Instant::now();
    loop {
        let invocations = rebuild_invocations(log, action_marker);
        if invocations.len() >= minimum {
            return invocations;
        }
        assert!(
            started.elapsed() < deadline,
            "expected at least {minimum} queued coordinated repair invocation(s) \
             of {action_marker} within {deadline:?} (FR-097 repair admission \
             before typed not-ready), got {invocations:#?}"
        );
        std::thread::sleep(POLL);
    }
}

#[test]
fn default_eight_scope_search_uses_one_batch_runner_process() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(r#"{"ok": true}"#);

    let outcome = gwt::search_project_index(
        &fixture.repo,
        "coordinator design",
        &[],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect("batch search succeeds");
    assert!(outcome.results.is_empty());

    let invocations = search_invocations(&fixture.runner_log);
    assert_eq!(
        invocations.len(),
        1,
        "default 8-scope search must spawn exactly one runner process \
         (one model load / one query encode), got {invocations:#?}"
    );
    let call = &invocations[0];
    assert!(
        call.contains("--action search-multi"),
        "batch search must use the versioned search-multi action: {call}"
    );
    for scope in [
        "issues",
        "specs",
        "memory",
        "discussions",
        "board",
        "works",
        "files-docs",
        "files",
    ] {
        assert!(
            call.contains(scope),
            "batch search must cover scope {scope}: {call}"
        );
    }
    assert!(
        call.contains("--worktree-hash"),
        "file scopes require the worktree hash in the batch request: {call}"
    );
}

/// SPEC #1939 Phase 71 T-IDX-436 / AS-30 / FR-417: the query encode is model
/// work, so `search-multi` must run while this process holds the host-wide
/// heavy lease at interactive priority. `search-multi` must not be the one
/// exception to the "at most one model-loaded runner tree" rule.
#[test]
fn search_multi_runs_under_an_interactive_heavy_lease() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture_with_script(r#"{"ok": true}"#, FAKE_RUNNER_RECORDS_HEAVY_TICKET);
    let ticket_path = fixture.repo.parent().expect("tmp root").join("ticket.json");
    let _ticket_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_TICKET", &ticket_path);

    gwt::search_project_index(
        &fixture.repo,
        "coordinator design",
        &[],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect("batch search succeeds");

    let raw = fs::read_to_string(&ticket_path).unwrap_or_else(|err| {
        panic!("search-multi must run under a published heavy ticket: {err}")
    });
    let ticket: serde_json::Value =
        serde_json::from_str(&raw).expect("heavy ticket must be valid json");
    assert_eq!(
        ticket["priority"].as_str(),
        Some("interactive-search"),
        "the query encode must be admitted at interactive priority: {ticket}"
    );
    let target = ticket["target"].as_str().unwrap_or_default();
    assert!(
        target.contains("--search"),
        "the heavy ticket must name the search scope so the holder is \
         recognizable in diagnostics: {ticket}"
    );
}

#[test]
fn search_heavy_admission_failure_does_not_spawn_a_runner() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(r#"{"ok": true}"#);
    gwt_core::runtime::ensure_project_index_runtime().expect("prime runtime");
    fs::create_dir_all(gwt_core::index_coordinator::coordinator_root().join("heavy.lock"))
        .expect("make the heavy lock unavailable");

    let error = gwt::search_project_index(
        &fixture.repo,
        "unavailable heavy lease",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("model work must not run without its heavy lease");

    assert_safe_public_unavailable(&error);
    assert!(search_invocations(&fixture.runner_log).is_empty());
}

#[test]
fn search_heavy_admission_respects_the_remaining_attempt_deadline() {
    use gwt_core::index_coordinator::{IndexCoordinator, TargetKey};

    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(r#"{"ok": true}"#);
    gwt_core::runtime::ensure_project_index_runtime().expect("prime runtime");
    let coordinator = IndexCoordinator::open_default().expect("coordinator");
    let _holder = coordinator
        .acquire_interactive_search_heavy(
            &TargetKey::search("other-repo", None),
            Duration::from_secs(1),
        )
        .expect("hold the model slot");
    let started = Instant::now();
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        started + Duration::from_secs(2),
    );

    let error = gwt::search_project_index(
        &fixture.repo,
        "contended heavy lease",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("a contended model slot must respect the attempt deadline");

    assert!(started.elapsed() < Duration::from_secs(5));
    assert_safe_public_unavailable(&error);
    assert!(search_invocations(&fixture.runner_log).is_empty());
}

#[test]
fn mixed_batch_selects_file_view_and_preserves_public_result_shape() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(
        r#"{"ok": true, "scopes": {"issues": {"state": "fresh"}, "files": {"state": "fresh"}}, "scope_results": {"issues": {"issueResults": []}, "files": {"results": [{"path": "src/z_overlay.rs", "description": "authoritative overlay", "fileType": "rs", "distance": 0.1234, "match_mode": "all_terms", "matched_terms": ["alpha", "beta"], "missing_terms": []}, {"path": "src/a_base.rs", "description": "visible base", "fileType": "rs", "distance": 0.1234, "match_mode": "all_terms", "matched_terms": ["alpha", "beta"], "missing_terms": []}]}}}"#,
    );

    let outcome = gwt::search_project_index(
        &fixture.repo,
        "alpha beta",
        &[IndexSearchScope::Issues, IndexSearchScope::Files],
        None,
        IndexSearchMatchMode::AllTerms,
        true,
    )
    .expect("verified file View results must decode through the public entrypoint");

    assert_eq!(
        outcome
            .results
            .iter()
            .map(|result| result.title.as_str())
            .collect::<Vec<_>>(),
        ["src/z_overlay.rs", "src/a_base.rs"],
        "equal wire-rounded distances must preserve the runner's raw-distance rank"
    );
    let overlay = &outcome.results[0];
    assert_eq!(overlay.scope, IndexSearchScope::Files);
    assert_eq!(overlay.subtitle, "rs");
    assert_eq!(overlay.preview, "authoritative overlay");
    assert_eq!(overlay.distance, Some(0.1234));
    assert_eq!(overlay.match_mode, Some(IndexSearchMatchMode::AllTerms));
    assert_eq!(overlay.matched_terms, ["alpha", "beta"]);
    assert!(overlay.missing_terms.is_empty());
    assert_eq!(
        overlay.target,
        IndexSearchTarget::File {
            path: "src/z_overlay.rs".to_string()
        }
    );

    let invocations = search_invocations(&fixture.runner_log);
    assert_eq!(invocations.len(), 1, "file search must stay single-process");
    assert!(
        invocations[0].contains("--file-index-protocol v2"),
        "a file scope must select the atomic Worktree View protocol at the \
         production runner boundary: {}",
        invocations[0]
    );
}

#[test]
fn mixed_search_serves_healthy_results_and_reports_stopped_scope_without_repair() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(
        &serde_json::json!({
            "ok": true,
            "scopes": {
                "issues": {"state": "corrupt", "reason": "repair_stopped"},
                "specs": {"state": "fresh"},
            },
            "scope_results": {
                "issues": {"issueResults": [{"number": 1, "title": "excluded"}]},
                "specs": {"specResults": [{"spec_id": 5429, "title": "healthy"}]},
            },
        })
        .to_string(),
    );
    let outcome = gwt::search_project_index(
        &fixture.repo,
        "healthy scope",
        &[IndexSearchScope::Issues, IndexSearchScope::Specs],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect("a stopped scope must not fail the healthy scope's search");
    assert_eq!(outcome.results.len(), 1);
    assert_eq!(outcome.results[0].scope, IndexSearchScope::Specs);
    assert_eq!(outcome.unavailable_scopes.len(), 1);
    assert_eq!(outcome.unavailable_scopes[0].scope, "issues");
    assert_eq!(outcome.unavailable_scopes[0].reason, "repair_stopped");
    assert_eq!(search_invocations(&fixture.runner_log).len(), 1);
    assert!(rebuild_invocations(&fixture.runner_log, "--action index-issues").is_empty());
}

#[test]
fn stale_scopes_surface_on_success_payload_with_refresh_marker() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(
        r#"{"ok": true, "scopes": {"issues": {"state": "stale"}}, "stale_scopes": ["issues"]}"#,
    );

    let outcome = gwt::search_project_index(
        &fixture.repo,
        "stale issue lookup",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect("stale scopes still return verified results");

    assert_eq!(
        outcome.stale_scopes,
        vec!["issues".to_string()],
        "healthy-but-stale scopes must be reported additively (FR-387)"
    );
    assert!(
        outcome.refresh_queued,
        "a single-flight refresh must be queued for stale scopes (FR-387)"
    );
}

#[test]
fn missing_scope_returns_typed_not_ready_instead_of_silent_empty_success() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture(r#"{"ok": true, "scopes": {"files": {"state": "missing"}}}"#);
    // Keep the repair wait short for the test; production default is 30s
    // (FR-388).
    let _wait_env = ScopedEnvOverride::set("GWT_INDEX_SEARCH_REPAIR_WAIT_MS", "200");

    let error = gwt::search_project_index(
        &fixture.repo,
        "missing files scope",
        &[IndexSearchScope::Files],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect_err("missing scope must not degrade into a silent empty success");

    match error {
        IndexSearchError::NotReady(not_ready) => {
            assert!(
                not_ready
                    .affected_scopes
                    .iter()
                    .any(|scope| scope == "files"),
                "affected scopes must name the missing scope: {not_ready:?}"
            );
            assert!(
                not_ready.waited_ms >= 200,
                "the caller must have waited for repair before failing: {not_ready:?}"
            );
            assert!(
                not_ready.retry_after_ms > 0,
                "retry information is mandatory: {not_ready:?}"
            );
        }
        other => panic!("expected typed INDEX_NOT_READY, got {other:?}"),
    }
    assert_eq!(INDEX_NOT_READY_EXIT_CODE, 75);
}

/// Issue #4455 AC-3: while a scope is being rebuilt, a blocking search must
/// answer that the rebuild is in flight instead of holding the caller for the
/// full repair wait. `gwt-search` uses this as a mandatory preflight, so a
/// silent stall — or a bare "missing" — is not a usable answer.
#[test]
fn scope_under_rebuild_reports_the_rebuild_instead_of_holding_the_caller() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture(r#"{"ok": true, "scopes": {"specs": {"state": "missing"}}}"#);
    gwt_core::runtime::ensure_project_index_runtime()
        .expect("prime the managed runtime outside the measured window");

    // No `GWT_INDEX_SEARCH_REPAIR_WAIT_MS` override: this measures the
    // production join window, which used to be the full 30 seconds.
    let started = Instant::now();
    let error = gwt::search_project_index(
        &fixture.repo,
        "specs scope under rebuild",
        &[IndexSearchScope::Specs],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect_err("a scope under rebuild must not degrade into a silent empty success");
    let elapsed = started.elapsed();

    let IndexSearchError::NotReady(not_ready) = error else {
        panic!("expected typed INDEX_NOT_READY while the rebuild is in flight, got {error:?}");
    };
    assert!(
        not_ready.rebuild_in_progress,
        "the caller must be told a rebuild is running: {not_ready:?}"
    );
    assert_eq!(
        not_ready.rebuilding_scopes,
        vec!["specs".to_string()],
        "the scopes being rebuilt must be named: {not_ready:?}"
    );
    assert!(
        not_ready.retry_after_ms > 0,
        "retry information is mandatory: {not_ready:?}"
    );
    assert!(
        elapsed < Duration::from_secs(15),
        "the caller was held for the whole repair wait instead of being told \
         the rebuild is in flight (waited {elapsed:?})"
    );
}

#[test]
fn typed_v2_not_ready_canonicalizes_file_pair_repair_and_retries_fallback() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture_with_script(r#"{"ok": true}"#, FAKE_RUNNER_V2_NOT_READY_THEN_FALLBACK);
    let _wait_env = ScopedEnvOverride::set("GWT_INDEX_SEARCH_REPAIR_WAIT_MS", "3000");

    let outcome = gwt::search_project_index(
        &fixture.repo,
        "recover explicit v2 files",
        &[IndexSearchScope::Files, IndexSearchScope::FilesDocs],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect("typed v2 NotReady must join repair and retry the healthy fallback");

    assert_eq!(
        outcome.stale_scopes,
        vec!["files".to_string(), "files-docs".to_string()]
    );
    assert!(outcome.refresh_queued);
    let log = fs::read_to_string(&fixture.runner_log).expect("runner log");
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("--action search-multi"))
            .count(),
        2,
        "one initial search and one post-repair retry are required:\n{log}"
    );
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("--action index-files "))
            .count(),
        1,
        "the coordinated file repair must be single-flight:\n{log}"
    );
    assert!(
        !log.lines()
            .any(|line| line.contains("--action index-files-docs")),
        "the atomic file View repair must never schedule a duplicate docs job:\n{log}"
    );
    assert!(
        log.lines()
            .filter(|line| line.contains("--action status"))
            .all(|line| line.contains("--file-index-protocol v2")),
        "every repair status probe for file scopes must inspect v2:\n{log}"
    );
}

#[test]
fn ambient_deadline_expiry_after_broken_scope_stays_typed_not_ready() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture(r#"{"ok": true, "scopes": {"files": {"state": "missing"}}}"#);
    gwt_core::runtime::ensure_project_index_runtime()
        .expect("prime the managed runtime outside the shortened search deadline");
    // Issue #4033: the attempt budget has to cover git context resolution and
    // the first `search-multi` subprocess before the broken scope is even
    // observed. A budget sized to "just enough" made a loaded CI runner decide
    // which error type came back — the search failed before it could classify
    // the broken scope, and an unrelated PR went red. The injected delay makes
    // every runner call cost far more than the three-fold slowdown that did
    // it, and the budget below is a hang guard for that prologue rather than a
    // calibrated one; the deadline is still what ends the repair wait.
    let _slow_runner_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_STARTUP_DELAY", "0.3");
    let _deadline_env = ScopedEnvOverride::set("GWT_INDEX_SEARCH_RUNNER_DEADLINE_MS", "2000");
    let _wait_env = ScopedEnvOverride::set("GWT_INDEX_SEARCH_REPAIR_WAIT_MS", "30000");

    let error = gwt::search_project_index(
        &fixture.repo,
        "deadline while files repair remains pending",
        &[IndexSearchScope::Files],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect_err("a broken scope at the hard deadline must remain typed NotReady");

    let IndexSearchError::NotReady(not_ready) = error else {
        panic!("expected typed INDEX_NOT_READY after repair deadline, got {error:?}");
    };
    assert_eq!(not_ready.affected_scopes, vec!["files".to_string()]);
    assert!(not_ready.waited_ms > 0, "{not_ready:?}");
    assert!(not_ready.retry_after_ms > 0, "{not_ready:?}");
}

#[test]
fn healthy_query_failure_returns_typed_non_retryable_error_without_repair_wait() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(
        r#"{"ok": false, "error_code": "SEARCH_FAILED", "retryable": false, "error": "issues query failed: query embedding rejected", "affected_scopes": ["issues"]}"#,
    );

    let error = gwt::search_project_index(
        &fixture.repo,
        "healthy query contract failure",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        true,
    )
    .expect_err("a healthy query failure must surface immediately");

    assert_eq!(error.error_code(), Some("SEARCH_FAILED"));
    assert!(!error.retryable());
    match error {
        IndexSearchError::SearchFailed(failed) => {
            assert_eq!(failed.affected_scopes, vec!["issues".to_string()]);
            assert!(failed.reason.contains("query embedding rejected"));
        }
        other => panic!("expected typed SEARCH_FAILED, got {other:?}"),
    }
    assert_eq!(
        search_invocations(&fixture.runner_log).len(),
        1,
        "healthy query failure must not enter status polling or repair wait"
    );
}

#[test]
fn non_blocking_missing_issue_scope_fails_promptly_and_queues_coordinated_repair() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture(r#"{"ok": true, "scopes": {"issues": {"state": "missing"}}}"#);

    let started = Instant::now();
    let error = gwt::search_project_index(
        &fixture.repo,
        "missing issues scope",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("a missing scope must fail typed, never silently succeed (FR-097)");
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(5),
        "the non-blocking path must return promptly instead of joining the \
         repair wait window, took {elapsed:?}"
    );
    match error {
        IndexSearchError::NotReady(not_ready) => {
            assert!(
                not_ready
                    .affected_scopes
                    .iter()
                    .any(|scope| scope == "issues"),
                "affected scopes must name the missing issues scope: {not_ready:?}"
            );
            assert_eq!(
                not_ready.waited_ms, 0,
                "the non-blocking path must not report a repair wait: {not_ready:?}"
            );
            assert!(
                not_ready.retry_after_ms > 0,
                "a positive retry delay is mandatory: {not_ready:?}"
            );
        }
        other => panic!("expected typed INDEX_NOT_READY, got {other:?}"),
    }

    // T-IDX-416/417 (FR-097): the typed not-ready must be preceded by a
    // queued coordinated repair for the broken scope.
    wait_for_rebuild_invocations(
        &fixture.runner_log,
        "--action index-issues",
        1,
        Duration::from_secs(15),
    );
    // A single caller must admit exactly one repair job — never a fan-out.
    std::thread::sleep(Duration::from_millis(500));
    let repairs = rebuild_invocations(&fixture.runner_log, "--action index-issues");
    assert_eq!(
        repairs.len(),
        1,
        "one non-blocking search must queue exactly one coordinated repair: {repairs:#?}"
    );
}

#[test]
fn non_blocking_corrupt_spec_scope_fails_promptly_and_queues_coordinated_repair() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture(r#"{"ok": true, "scopes": {"specs": {"state": "corrupt"}}}"#);

    let error = gwt::search_project_index(
        &fixture.repo,
        "corrupt specs scope",
        &[IndexSearchScope::Specs],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("a corrupt scope must fail typed, never silently succeed (FR-097)");

    match error {
        IndexSearchError::NotReady(not_ready) => {
            assert!(
                not_ready
                    .affected_scopes
                    .iter()
                    .any(|scope| scope == "specs"),
                "affected scopes must name the corrupt specs scope: {not_ready:?}"
            );
            assert!(
                not_ready.reason.contains("corrupt"),
                "the typed reason must carry the corrupt state: {not_ready:?}"
            );
            assert!(
                not_ready.retry_after_ms > 0,
                "a positive retry delay is mandatory: {not_ready:?}"
            );
        }
        other => panic!("expected typed INDEX_NOT_READY, got {other:?}"),
    }

    wait_for_rebuild_invocations(
        &fixture.runner_log,
        "--action index-issues",
        1,
        Duration::from_secs(15),
    );
}

#[test]
fn concurrent_non_blocking_searches_coalesce_into_one_repair_admission() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture_with_blocking_rebuild(
        r#"{"ok": true, "scopes": {"issues": {"state": "missing"}}}"#,
    );

    let search = |caller| {
        let repo = fixture.repo.clone();
        let env = gwt_core::env::overrides();
        std::thread::spawn(move || {
            let _env = env.install();
            gwt::search_project_index(
                &repo,
                &format!("missing issues scope caller {caller}"),
                &[IndexSearchScope::Issues],
                None,
                IndexSearchMatchMode::Semantic,
                false,
            )
        })
    };

    // Pin the CI ordering: repair holds the heavy lease before the late
    // queries arrive. Starting all queries together can hide a fake runner
    // that never yields (Issues #4247 / #4281).
    let first = search(0).join();
    wait_for_rebuild_invocations(
        &fixture.runner_log,
        "--action index-issues",
        1,
        Duration::from_secs(15),
    );
    let late_callers: Vec<_> = (1..4).map(search).collect();
    let results: Vec<_> = std::iter::once(first)
        .chain(late_callers.into_iter().map(|caller| caller.join()))
        .collect();

    // Admission is synchronous in each caller. Once they return there is
    // nothing left to admit. Release and drain before asserting their results
    // so a failure cannot leave the fake runner parked after fixture teardown.
    fs::write(&fixture.release, b"go").expect("release parked rebuild");

    let coordinator = gwt_core::index_coordinator::IndexCoordinator::open_default()
        .expect("isolated coordinator");
    let repo_hash = gwt::index_worker::detect_repo_hash(&fixture.repo).expect("repo hash");
    let key = gwt_core::index_coordinator::TargetKey::repo_shared(repo_hash.as_str(), "issues");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let state: serde_json::Value = serde_json::from_slice(
            &fs::read(coordinator.target_state_path(&key)).expect("repair state"),
        )
        .expect("parse repair state");
        assert_eq!(state["epoch"], 1, "exactly one repair admission: {state}");
        if state["status"] != "running" {
            assert_eq!(state["status"], "completed", "repair must finish: {state}");
            break;
        }
        assert!(Instant::now() < deadline, "repair did not finish: {state}");
        std::thread::sleep(POLL);
    }

    for result in results {
        let error = result
            .expect("search caller thread")
            .expect_err("every concurrent caller gets the typed not-ready");
        assert!(
            matches!(error, IndexSearchError::NotReady(_)),
            "expected typed INDEX_NOT_READY, got {error:?}"
        );
    }

    let repairs = rebuild_invocations(&fixture.runner_log, "--action index-issues");
    let yields = fs::read_to_string(&fixture.runner_log)
        .expect("runner log")
        .lines()
        .filter(|line| *line == "yielded")
        .count();
    assert!(
        yields >= 1,
        "the late callers must have been served by the parked repair \
         yielding the heavy lease: {repairs:#?}"
    );
    assert_eq!(
        repairs.len().saturating_sub(yields),
        1,
        "concurrent non-blocking searches must share exactly one \
         host-coordinated repair admission (FR-097): {yields} yield(s), \
         {repairs:#?}"
    );
}

/// Issue #3866 AC-3/AC-5: `cancelled` and `repair_stopped` are stop states the
/// runner holds until an explicit `index.repair` (Issue #4205). A queued
/// repair is refused, so waiting cannot help: the blocking search must fail
/// fast and non-retryably instead of burning the 30 s repair wait.
#[test]
fn operator_stop_state_fails_fast_without_queueing_repair() {
    for reason in ["cancelled", "repair_stopped"] {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = setup_search_fixture(&format!(
            r#"{{"ok": true, "scopes": {{"issues": {{"state": "corrupt", "reason": "{reason}"}}}}}}"#
        ));

        let started = Instant::now();
        let error = gwt::search_project_index(
            &fixture.repo,
            "stopped issues scope",
            &[IndexSearchScope::Issues],
            None,
            IndexSearchMatchMode::Semantic,
            true,
        )
        .expect_err("a stopped scope must fail typed, never silently succeed");

        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{reason}: an operator stop state must not wait out the repair \
             window: {:?}",
            started.elapsed()
        );
        assert!(!error.retryable(), "{reason}: {error:?}");
        match &error {
            IndexSearchError::SearchFailed(failed) => {
                assert!(
                    failed.affected_scopes.iter().any(|scope| scope == "issues"),
                    "{reason}: {failed:?}"
                );
                assert!(failed.reason.contains(reason), "{reason}: {failed:?}");
                assert!(
                    failed.reason.contains("index.repair"),
                    "{reason}: the error must carry the recovery step: {failed:?}"
                );
            }
            other => panic!("{reason}: expected a non-retryable failure, got {other:?}"),
        }

        std::thread::sleep(Duration::from_millis(500));
        assert!(
            rebuild_invocations(&fixture.runner_log, "--action index-").is_empty(),
            "{reason}: the runner refuses queued repairs in a stop state, so \
             none may be queued"
        );
    }
}

#[test]
fn non_blocking_stale_scope_keeps_verified_results_and_refresh_contract() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(
        r#"{"ok": true, "scopes": {"issues": {"state": "stale"}}, "stale_scopes": ["issues"], "scope_results": {"issues": {"issueResults": [{"number": 42, "title": "Search index", "state": "open"}]}}}"#,
    );

    let outcome = gwt::search_project_index(
        &fixture.repo,
        "stale issue lookup",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect("stale verified results must keep flowing on the non-blocking path");

    assert_eq!(
        outcome.results.len(),
        1,
        "verified stale results must be returned, not dropped: {outcome:?}"
    );
    assert_eq!(outcome.results[0].title, "#42 Search index");
    assert_eq!(
        outcome.stale_scopes,
        vec!["issues".to_string()],
        "stale scopes stay reported additively (FR-387)"
    );
    assert!(
        outcome.refresh_queued,
        "the single-flight stale refresh contract stays unchanged (FR-387)"
    );
}

fn assert_safe_public_unavailable(error: &IndexSearchError) {
    assert_eq!(
        error,
        &IndexSearchError::Other("project index search is temporarily unavailable".to_string())
    );
    assert_eq!(error.error_code(), None);
    assert!(!error.retryable());
}

#[test]
fn spawn_failure_maps_to_safe_legacy_public_error_without_repair() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture(r#"{"ok": true}"#);
    // Prime the runtime while the fake python is executable so the manifest
    // is current, then break only the spawn: the venv python still exists
    // (runtime checks stay satisfied) but can no longer execute (T-IDX-418
    // spawn failure case).
    gwt_core::runtime::ensure_project_index_runtime().expect("prime project index runtime");
    {
        use std::os::unix::fs::PermissionsExt;
        let python = gwt_core::runtime::project_index_python_path();
        fs::set_permissions(&python, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    }

    let error = gwt::search_project_index(
        &fixture.repo,
        "spawn failure query",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("a spawn failure must surface through the legacy public error");

    assert_safe_public_unavailable(&error);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        rebuild_invocations(&fixture.runner_log, "--action index-").is_empty(),
        "an infrastructure failure must queue zero repair (repair is only \
         for classified missing/corrupt scopes)"
    );
}

#[test]
fn unstructured_runner_termination_maps_to_safe_legacy_public_error() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture_with_script(r#"{"ok": true}"#, FAKE_RUNNER_UNSTRUCTURED_FAILURE);

    let error = gwt::search_project_index(
        &fixture.repo,
        "unstructured failure query",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("an unstructured termination must surface through the public error");

    assert_safe_public_unavailable(&error);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        rebuild_invocations(&fixture.runner_log, "--action index-").is_empty(),
        "an unstructured termination must queue zero repair"
    );
}

#[test]
fn structured_stdout_failure_takes_precedence_over_stderr_progress() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture =
        setup_search_fixture_with_script(r#"{"ok": true}"#, FAKE_RUNNER_STRUCTURED_FAILURE);

    let error = gwt::search_project_index(
        &fixture.repo,
        "structured failure query",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("a structured runner failure must surface as a typed error");

    assert_eq!(
        error.error_code(),
        Some("SEARCH_FAILED"),
        "the structured stdout diagnostic must win over stderr progress \
         (T-IDX-418 structured-output precedence): {error:?}"
    );
    assert!(
        !error.retryable(),
        "a healthy-store query failure is non-retryable: {error:?}"
    );
    match &error {
        IndexSearchError::SearchFailed(failed) => {
            assert!(
                failed.reason.contains("bad hnsw segment"),
                "the reason must come from structured stdout: {failed:?}"
            );
            assert!(
                !failed.reason.contains("loading model"),
                "stderr progress noise must not mask the structured \
                 diagnostic: {failed:?}"
            );
            assert_eq!(failed.affected_scopes, vec!["issues".to_string()]);
        }
        other => panic!("expected typed SEARCH_FAILED, got {other:?}"),
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        rebuild_invocations(&fixture.runner_log, "--action index-").is_empty(),
        "a healthy query failure must queue zero repair (FR-097)"
    );
}

#[test]
fn runner_deadline_expiry_maps_to_search_unavailable_and_reaps_process_tree() {
    let _env_lock = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fixture = setup_search_fixture_with_script(r#"{"ok": true}"#, FAKE_RUNNER_DEADLINE_TREE);
    // Production default stays 30 seconds (FR-103); the test bounds it tight
    // but leaves the fake runner's cold start room to write the descendant
    // pid file first — 500ms lost that race about once in three under load.
    let _deadline_env = ScopedEnvOverride::set("GWT_INDEX_SEARCH_RUNNER_DEADLINE_MS", "2000");

    let started = Instant::now();
    let error = gwt::search_project_index(
        &fixture.repo,
        "deadline expiry query",
        &[IndexSearchScope::Issues],
        None,
        IndexSearchMatchMode::Semantic,
        false,
    )
    .expect_err("a runner that outlives its deadline must surface as a public error");
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(10),
        "the interactive attempt must stop at the deadline instead of \
         waiting for the runner (FR-103), took {elapsed:?}"
    );
    assert_safe_public_unavailable(&error);

    // FR-103: the complete process tree — including the descendant the
    // runner backgrounded — must be terminated and reaped by the deadline.
    let descendant = wait_for_pid_file(&fixture.descendant, Duration::from_secs(5));
    wait_for_process_exit(descendant, Duration::from_secs(5));
}

/// Poll for the descendant pid file the deadline-tree fake runner writes.
fn wait_for_pid_file(path: &Path, deadline: Duration) -> u32 {
    let started = Instant::now();
    loop {
        if let Some(pid) = fs::read_to_string(path)
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok())
        {
            return pid;
        }
        assert!(
            started.elapsed() < deadline,
            "descendant pid file was not written at {}",
            path.display()
        );
        std::thread::sleep(POLL);
    }
}

/// Poll `kill -0` until the process is gone.
fn wait_for_process_exit(pid: u32, deadline: Duration) {
    let started = Instant::now();
    loop {
        let alive = gwt_core::process::hidden_command("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !alive {
            return;
        }
        assert!(
            started.elapsed() < deadline,
            "process {pid} survived the deadline-driven tree termination"
        );
        std::thread::sleep(POLL);
    }
}

fn init_git_repo(path: &Path) {
    let output = gwt_core::process::hidden_command("git")
        .args(["init", path.to_str().unwrap()])
        .output()
        .expect("git init");
    assert!(output.status.success(), "git init failed");
    for (key, value) in [
        ("user.email", "test@example.com"),
        ("user.name", "Test User"),
    ] {
        let output = gwt_core::process::hidden_command("git")
            .args(["config", key, value])
            .current_dir(path)
            .output()
            .expect("git config");
        assert!(output.status.success(), "git config {key} failed");
    }
}

fn add_origin(path: &Path, url: &str) {
    let output = gwt_core::process::hidden_command("git")
        .args(["remote", "add", "origin", url])
        .current_dir(path)
        .output()
        .expect("git remote add origin");
    assert!(output.status.success(), "git remote add origin failed");
}

fn commit_file(path: &Path, name: &str, body: &str) {
    fs::write(path.join(name), body).expect("write commit file");
    let add = gwt_core::process::hidden_command("git")
        .args(["add", name])
        .current_dir(path)
        .output()
        .expect("git add");
    assert!(add.status.success(), "git add failed");
    let commit = gwt_core::process::hidden_command("git")
        .args(["commit", "-m", "init"])
        .current_dir(path)
        .output()
        .expect("git commit");
    assert!(commit.status.success(), "git commit failed");
}
