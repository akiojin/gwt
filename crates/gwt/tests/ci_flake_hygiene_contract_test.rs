//! Contract tests for the CI half of the test-hygiene gates (SPEC #4551).
//!
//! `crates/gwt-core/tests/test_hygiene_test.rs` rejects mechanisms (A) and (B)
//! statically, at the moment the offending line is written. Mechanism (C) —
//! a child process or resource the suite never reaps — has no textual shape to
//! scan for: it only exists while the suite runs. It therefore lives in
//! `test.yml` as a runtime step, and these tests pin the wiring: a gate nobody
//! invokes is indistinguishable from no gate at all.
//!
//! - T-050 / AC-5: `Test (Rust)` fails when the suite leaves a process from the
//!   build tree alive behind it.

use serde_yaml::Value;
use std::fs;
use std::path::{Path, PathBuf};

const TEST_WORKFLOW: &str = ".github/workflows/test.yml";
const ORPHAN_SCRIPT: &str = "scripts/ci-check-orphan-processes.sh";
const CHANGES_JOB: &str = "source-sync";
const RUST_TEST_JOB: &str = "test";
const CORE_STABILITY_JOB: &str = "test-windows-core-stability";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("gwt crate must be nested under crates/")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    let path = repo_root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// A second start overwrites the PID that cleanup stops, so the first process
/// would outlive the script.
#[test]
fn browser_check_scripts_start_one_keepalive_connection() {
    for script in [
        "scripts/verify-issue-3287.sh",
        "scripts/verify-issue-5023.sh",
    ] {
        let starts = read(script).matches("CHECK_KEEPALIVE_PID=$!").count();
        assert_eq!(starts, 1, "{script} must own exactly one connection");
    }
}

fn test_workflow() -> Value {
    serde_yaml::from_str(&read(TEST_WORKFLOW)).expect("test.yml must be valid YAML")
}

fn job(doc: &Value, id: &str) -> Value {
    doc.get("jobs")
        .and_then(|jobs| jobs.get(id))
        .cloned()
        .unwrap_or_else(|| panic!("{TEST_WORKFLOW} must keep the `{id}` job"))
}

/// The `run:` bodies of a job's steps, in declaration order.
fn run_steps(job: &Value) -> Vec<(String, String)> {
    job.get("steps")
        .and_then(Value::as_sequence)
        .unwrap_or_else(|| panic!("a job must declare steps"))
        .iter()
        .filter_map(|step| {
            let run = step.get("run").and_then(Value::as_str)?;
            let name = step
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            Some((name.to_string(), run.to_string()))
        })
        .collect()
}

fn index_of_step_running(steps: &[(String, String)], needle: &str) -> Option<usize> {
    steps.iter().position(|(_, run)| run.contains(needle))
}

/// T-050 / AC-5: the check exists, and it runs where it can still see what the
/// suite left behind — in the same job, after the suite.
#[test]
fn the_rust_test_job_checks_for_processes_the_suite_failed_to_reap() {
    let doc = test_workflow();
    let steps = run_steps(&job(&doc, RUST_TEST_JOB));

    let suite = index_of_step_running(&steps, "cargo nextest run --workspace")
        .expect("`Test (Rust)` must run the workspace with per-test timeouts");
    let orphan_check = index_of_step_running(&steps, ORPHAN_SCRIPT).unwrap_or_else(|| {
        panic!("`Test (Rust)` must run {ORPHAN_SCRIPT} (SPEC #4551 T-050 / AC-5)")
    });

    assert!(
        orphan_check > suite,
        "{ORPHAN_SCRIPT} must run after the suite it inspects; \
         suite at step {suite}, check at step {orphan_check}"
    );
}

/// The orphan check must report what it found. A step that fails with no
/// process list turns a diagnosable leak into an unexplained red run, which is
/// the failure mode SPEC #4551 exists to remove.
#[test]
fn the_orphan_process_check_reports_the_surviving_command_lines() {
    let script = read(ORPHAN_SCRIPT);
    assert!(
        script.contains("cmdline") || script.contains("args"),
        "{ORPHAN_SCRIPT} must print the surviving command lines"
    );
    assert!(
        script.contains("exit 1"),
        "{ORPHAN_SCRIPT} must fail the step when a process survives"
    );
}

/// Issue #5170: GitHub's pull request file listing and `base.sha` stay at the
/// base tip from when the PR was opened. PR #7413's head had merged a base 52
/// merges newer, so 491 files were classified instead of its 3. The
/// classifier must read the merge commit CI tests, guarded by the event head,
/// and keep the listing only as the fallback.
#[test]
fn the_change_classifier_compares_the_tested_merge_commit_before_the_pr_listing() {
    let doc = test_workflow();
    let classifier = job(&doc, CHANGES_JOB);
    let step = classifier["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| step["id"].as_str() == Some("classify"))
        .expect("the classification job must keep its `classify` step");
    assert_eq!(
        step["env"]["PR_HEAD"],
        "${{ github.event.pull_request.head.sha }}"
    );
    let run = step["run"].as_str().unwrap();
    let guard = run
        .find("\"$(git rev-parse --verify --quiet 'HEAD^2')\" = \"$PR_HEAD\"")
        .expect("only the merge commit of this exact PR head may replace the listing");
    let diff = run
        .find("git diff --name-only --no-renames 'HEAD^1...HEAD^2'")
        .expect("pull requests must be compared against the current base tip");
    let listing = run
        .find("[ -n \"$files\" ] || files=$(gh api \"repos/$REPO/pulls/$PR_NUMBER/files\"")
        .expect("the PR file listing may only fill an empty comparison");
    assert!(guard < diff && diff < listing);
}

/// A gate that cannot be reproduced outside CI gets disabled instead of fixed.
#[test]
fn the_orphan_process_check_is_executable() {
    let path = repo_root().join(ORPHAN_SCRIPT);
    assert!(path.is_file(), "{ORPHAN_SCRIPT} must exist");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert!(mode & 0o111 != 0, "{ORPHAN_SCRIPT}: mode {mode:o}");
    }
}

/// SPEC #4740 AC-8: startup readiness is fixed; restore the complete core
/// suite on native Windows without serializing, filtering, or retrying it.
#[test]
fn windows_core_stability_runs_the_complete_suite_five_times_at_default_parallelism() {
    let doc = test_workflow();
    let producer = job(&doc, "test-windows-core-build");
    assert_eq!(producer["runs-on"].as_str(), Some("windows-latest"));
    assert_eq!(producer["needs"].as_str(), Some("source-sync"));
    assert_eq!(
        producer["if"].as_str(),
        Some("${{ !cancelled() && github.base_ref != 'develop' && needs.source-sync.outputs.specs_only != 'true' }}")
    );
    let producer_steps = run_steps(&producer);
    let build_steps = producer["steps"].as_sequence().unwrap();
    let cache = build_steps
        .iter()
        .position(|step| step["uses"].as_str() == Some("Swatinem/rust-cache@v2"))
        .unwrap();
    for command in [
        "node scripts/ci-windows-tests.mjs build core",
        "cargo test -p gwt-core --all-features --doc",
    ] {
        let index = build_steps
            .iter()
            .position(|step| {
                step["run"]
                    .as_str()
                    .is_some_and(|run| run.contains(command))
            })
            .unwrap();
        assert!(index > cache, "retain the shared cache configuration");
        assert_eq!(build_steps[index]["env"]["CARGO_PROFILE_DEV_DEBUG"], "0");
    }
    assert!(producer["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
    assert_eq!(
        producer_steps
            .iter()
            .filter(|(_, run)| run.contains("node scripts/ci-windows-tests.mjs build core"))
            .count(),
        1,
        "build every core harness once before sharing it"
    );
    let doctests = &producer_steps
        .iter()
        .find(|(_, run)| run.contains("cargo test -p gwt-core --all-features --doc"))
        .expect("prebuilt harnesses must retain all five Cargo doctest passes")
        .1;
    assert!(doctests.contains("1..5"));
    assert!(doctests.contains("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"));
    let upload = producer["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/upload-artifact@"))
        })
        .expect("share the complete core test artifacts");
    assert_eq!(upload["with"]["name"].as_str(), Some("windows-core-tests"));
    assert_eq!(upload["with"]["if-no-files-found"].as_str(), Some("error"));
    let paths = upload["with"]["path"].as_str().unwrap();
    assert!(paths.contains("target/debug/deps/*.exe"));
    assert!(paths.contains("target/debug/deps/*.dll"));
    assert!(paths.contains("target/ci-windows-tests-core.json"));
    let core = job(&doc, CORE_STABILITY_JOB);
    assert_eq!(
        core.get("runs-on").and_then(Value::as_str),
        Some("windows-latest")
    );
    // #5059: a failed/unknown source comparison still runs the producer.
    // #5565: reject a failed producer even when it already uploaded artifacts.
    assert_eq!(
        core.get("if").and_then(Value::as_str),
        Some("${{ !cancelled() && needs.test-windows-core-build.result == 'success' }}")
    );
    assert_eq!(
        core["needs"],
        serde_yaml::from_str::<Value>("[source-sync, test-windows-core-build]").unwrap()
    );
    assert!(core.get("continue-on-error").is_none());
    assert!(
        core.get("concurrency")
            .and_then(|value| value.get("group"))
            .and_then(Value::as_str)
            .unwrap()
            .contains("${{ matrix.run }}"),
        "each matrix run must have independent concurrency admission"
    );
    let strategy = core.get("strategy").expect("five independent Windows runs");
    assert_eq!(
        strategy.get("fail-fast").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        strategy.get("max-parallel").and_then(Value::as_u64),
        Some(5)
    );
    let runs: Vec<_> = strategy
        .get("matrix")
        .and_then(|matrix| matrix.get("run"))
        .and_then(Value::as_sequence)
        .expect("the matrix must schedule exactly five full-suite runs")
        .iter()
        .map(Value::as_u64)
        .collect();
    assert_eq!(runs, [Some(1), Some(2), Some(3), Some(4), Some(5)]);
    let steps = run_steps(&core);
    let download = core["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/download-artifact@"))
        })
        .expect("each stability run consumes the shared core build");
    assert_eq!(
        download["with"]["name"].as_str(),
        Some("windows-core-tests")
    );
    assert!(
        steps
            .iter()
            .all(|(_, run)| !run.contains("cargo test")
                && !run.contains("ci-windows-tests.mjs build"))
    );
    let repeat = steps
        .iter()
        .position(|(_, run)| {
            run.lines()
                .any(|line| line.trim() == "node scripts/ci-windows-tests.mjs run-core")
        })
        .expect("each matrix runner must use default test parallelism");
    let run = &steps[repeat].1;
    assert!(run.contains("Remove-Item Env:RUST_TEST_THREADS"));
    let repeat_step = core
        .get("steps")
        .and_then(Value::as_sequence)
        .unwrap()
        .iter()
        .find(|step| step.get("run").and_then(Value::as_str) == Some(run.as_str()))
        .unwrap();
    assert_eq!(
        repeat_step
            .get("env")
            .and_then(|env| env.get("CORE_STABILITY_RUN"))
            .and_then(Value::as_str),
        Some("${{ matrix.run }}")
    );
    assert!(
        run.contains("Write-Host") && run.contains("$env:CORE_STABILITY_RUN"),
        "report the matrix run number in CI logs"
    );
    assert!(run.contains("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"));
    assert!(!run.contains("1..5") && !run.contains("ForEach-Object"));
    let commands: Vec<_> = run
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("node scripts/ci-windows-tests.mjs"))
        .collect();
    assert_eq!(commands, ["node scripts/ci-windows-tests.mjs run-core"]);
    assert!(!run.contains("--test-threads"));
    assert!(steps
        .iter()
        .all(|(_, run)| !run.contains("ci-windows-tests.mjs run-core-index")));
    let index_job = job(&doc, "test-windows-index-stability");
    assert_eq!(index_job["runs-on"].as_str(), Some("windows-latest"));
    assert_eq!(
        index_job["needs"],
        serde_yaml::from_str::<Value>("[source-sync, test-windows-core-build]").unwrap()
    );
    assert_eq!(
        index_job["if"].as_str(),
        Some("${{ !cancelled() && needs.test-windows-core-build.result == 'success' }}")
    );
    assert!(
        index_job["strategy"].is_null(),
        "keep all twenty runs on one host"
    );
    assert!(index_job["continue-on-error"].is_null());
    let index_steps = index_job["steps"].as_sequence().unwrap();
    assert!(index_steps.iter().any(|step| {
        step["uses"]
            .as_str()
            .is_some_and(|uses| uses.starts_with("actions/download-artifact@"))
            && step["with"]["name"].as_str() == Some("windows-core-tests")
    }));
    let index = index_steps
        .iter()
        .find(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("ci-windows-tests.mjs run-core-index"))
        })
        .expect("retain twenty additional complete index coordinator runs");
    assert!(index["if"].is_null());
    assert!(index["continue-on-error"].is_null());
    let index_run = index["run"].as_str().unwrap();
    assert!(index_run.contains("1..20"));
    assert!(index_run.contains("Remove-Item Env:RUST_TEST_THREADS"));
    assert!(index_run.contains("if ($LASTEXITCODE -ne 0) { $failures++ }"));
    assert!(index_run.contains("if ($failures -ne 0) { exit 1 }"));
    assert!(!index_run.contains("--test-threads"));
    assert!(
        run_steps(&index_job)
            .iter()
            .all(|(_, run)| !run.contains("cargo test")
                && !run.contains("ci-windows-tests.mjs build"))
    );
    assert!(core
        .get("steps")
        .and_then(Value::as_sequence)
        .unwrap()
        .iter()
        .all(|step| step.get("continue-on-error").is_none()
            || step.get("uses").and_then(Value::as_str) == Some("Swatinem/rust-cache@v2")));
}

/// A failed or skipped stability job must fail the existing protected check,
/// rather than letting GitHub treat a skipped dependent job as success.
#[test]
fn the_required_windows_check_requires_successful_core_stability() {
    let doc = test_workflow();
    let regressions = job(&doc, "test-windows-rust");
    assert_eq!(
        regressions.get("name").and_then(Value::as_str),
        Some("Test (Windows regressions)")
    );
    assert_eq!(regressions["needs"].as_str(), Some("source-sync"));
    assert_eq!(
        regressions.get("if").and_then(Value::as_str),
        Some("${{ !cancelled() && github.base_ref != 'develop' && needs.source-sync.outputs.specs_only != 'true' }}")
    );
    let windows = job(&doc, "test-windows-required");
    assert_eq!(
        windows.get("name").and_then(Value::as_str),
        Some("Test (Rust, Windows)")
    );
    assert_eq!(
        windows.get("runs-on").and_then(Value::as_str),
        Some("ubuntu-slim")
    );
    let needs: Vec<_> = windows
        .get("needs")
        .and_then(Value::as_sequence)
        .expect("the protected check must aggregate every Windows workload")
        .iter()
        .map(|dependency| {
            dependency
                .as_str()
                .expect("job dependency must be a string")
        })
        .collect();
    assert_eq!(
        needs,
        [
            CORE_STABILITY_JOB,
            "test-windows-index-stability",
            "test-windows-index-e2e",
            "test-windows-rust",
            "test-windows-rust-lib",
            "test-windows-warm",
            "source-sync"
        ]
    );
    assert_eq!(
        windows.get("if").and_then(Value::as_str),
        // Issue #5170: a specs-only change is the one case that skips it.
        Some("${{ always() && github.base_ref != 'develop' && needs.source-sync.outputs.specs_only != 'true' }}")
    );
    let guard = &windows.get("steps").and_then(Value::as_sequence).unwrap()[0];
    assert_eq!(guard.get("shell").and_then(Value::as_str), Some("bash"));
    assert_eq!(
        guard
            .get("env")
            .and_then(|env| env.get("CORE_STABILITY_RESULT"))
            .and_then(Value::as_str),
        Some("${{ needs.test-windows-core-stability.result }}")
    );
    assert_eq!(
        guard
            .get("env")
            .and_then(|env| env.get("WINDOWS_RESULT"))
            .and_then(Value::as_str),
        Some("${{ needs.test-windows-rust.result }}")
    );
    assert_eq!(
        guard["env"]["INDEX_STABILITY_RESULT"].as_str(),
        Some("${{ needs.test-windows-index-stability.result }}")
    );
    assert_eq!(
        guard["env"]["WARM_RESULT"].as_str(),
        Some("${{ needs.test-windows-warm.result }}")
    );
    let run = guard
        .get("run")
        .and_then(Value::as_str)
        .expect("guard must run");
    assert!(run.contains("echo"), "report the dependency result");
    assert!(run.contains("test \"$CORE_STABILITY_RESULT\" = success"));
    assert!(run.contains("test \"$INDEX_STABILITY_RESULT\" = success"));
    assert_eq!(
        guard["env"]["INDEX_E2E_RESULT"].as_str(),
        Some("${{ needs.test-windows-index-e2e.result }}")
    );
    assert!(run.contains("test \"$INDEX_E2E_RESULT\" = success"));
    assert!(run.contains("test \"$WINDOWS_RESULT\" = success"));
    assert!(run.contains("test \"$WARM_RESULT\" = success"));
    assert!(guard.get("continue-on-error").is_none() && guard.get("if").is_none());
}
