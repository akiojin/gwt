//! Contract tests for CI queue capacity control (Issue #4119).
//!
//! On 2026-09-07 12:00Z, 19 open PRs × 17 checks put 36 runs into the GitHub
//! Actions queue: 35 queued, 0 in progress, and the top-priority PR (#4116)
//! did not start a single check for over 15 minutes. Every develop merge turns
//! every other PR `BEHIND` (branch protection is `strict`), every
//! update-branch re-runs all 17 checks, and nothing cancelled the superseded
//! runs, so one branch held 3–5 queued runs at once. Measured on the jobs API
//! for the 212 jobs created between 11:43Z and 12:40Z, queue latency was
//! p90 33.6 min and max 40.6 min.
//!
//! Two GitHub Actions features contain this: a per-PR `concurrency` group with
//! `cancel-in-progress` so a product push supersedes the previous run, and a
//! path filter that keeps docs-only changes off the heavy Windows jobs and the
//! WebView E2E job (before it became required). These tests pin both, plus the property that the filter
//! never touches a required status check.
//!
//! Issue #4872 removes the cause rather than containing it: develop lands
//! through a GitHub merge queue, so a merge no longer sends every other PR
//! back through update-branch. The queue only works if the same workflows
//! report under `merge_group`, which the tests below pin as well.
//! Issue #5059 moves Test cancellation to jobs after a Git comparison: base
//! synchronization must not discard an in-flight long measurement.

use serde_yaml::Value;
use std::fs;
use std::path::PathBuf;

const WORKFLOWS: &str = ".github/workflows";
const TEST_WORKFLOW: &str = "test.yml";
const RELEASE_WORKFLOW: &str = "release.yml";
/// The workflows that run post-merge CI on a develop push (Issue #5169).
const POST_MERGE_CALLERS: &[&str] = &["test.yml", "lint.yml", "build.yml"];
/// `(release.yml job, workflow it calls)`
/// (pr-ci-throughput FR-024): the three that a develop push runs through the
/// release run, so a candidate is published only from a tree that passed.
const CANDIDATE_CHECKS: &[(&str, &str)] = &[
    ("verify-build", "build.yml"),
    ("verify-test", "test.yml"),
    ("verify-lint", "lint.yml"),
];
/// FR-023: true for every event but a pull request to develop.
const NOT_A_DEVELOP_PULL_REQUEST: &str = "github.base_ref != 'develop'";
/// Also true for a dependency update, which only `Check (Windows)` runs for.
const UNLESS_A_DEPENDENCY_UPDATE: &str =
    "(github.base_ref != 'develop' || github.event.pull_request.user.login == 'dependabot[bot]')";
/// True for a develop push and a merge group, false for every pull request.
const CANDIDATE_ONLY: &str = "github.base_ref == ''";
const PUSH_KEEPS_RUNNING: &str = "${{ github.event_name != 'push' }}";
/// Issue #5170: the file classification lives in the one Test gate job. A
/// separate gate job waited for its own runner and enqueued the jobs reading
/// it behind the rest of the run, which put the long ones at the queue's tail.
const CHANGES_JOB: &str = "source-sync";
const DOCS_ONLY_OUTPUT: &str = "needs.source-sync.outputs.docs_only";

/// Mirror of the develop branch protection `required_status_checks.contexts`
/// (`gh api repos/akiojin/gwt/branches/develop/protection`, 2026-09-07). A job
/// carrying one of these names must run unconditionally: GitHub reports a
/// skipped job as passing, so a required check gated by the path filter would
/// let a PR merge without ever running it.
const REQUIRED_CHECKS: &[&str] = &[
    "Clippy & Rustfmt",
    "Test (Rust)",
    "Build",
    "Test (Python runner)",
    "Test (Rust, Windows)",
    "Test (Frontend + WebView E2E)",
    "Cargo Deny (advisories + sources)",
    "Check (Windows)",
    "Check (macOS)",
    // Issue #4522. Added to the protection contexts once lint.yml's
    // `Clippy (macOS)` job had landed on develop — adding a context before
    // the job exists strands every open PR on a check that never reports.
    "Clippy (macOS)",
];

/// Heavy, non-required jobs in `test.yml` that a documentation edit cannot
/// affect: the Windows agent launch E2E job.
const DOCS_SKIPPABLE_JOBS: &[&str] = &["test-windows-agent-launch-e2e"];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("gwt crate must be nested under crates/")
        .to_path_buf()
}

fn workflows() -> Vec<(String, Value)> {
    let dir = repo_root().join(WORKFLOWS);
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| entry.expect("workflow dir entry").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".yml"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let path = dir.join(&name);
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
            let doc: Value = serde_yaml::from_str(&text)
                .unwrap_or_else(|error| panic!("{name} must be valid YAML: {error}"));
            (name, doc)
        })
        .collect()
}

fn workflow(name: &str) -> Value {
    workflows()
        .into_iter()
        .find(|(file, _)| file == name)
        .map(|(_, doc)| doc)
        .unwrap_or_else(|| panic!("{WORKFLOWS}/{name} must exist"))
}

#[test]
fn windows_diagnostic_is_a_fixed_private_output_workflow() {
    use sha2::{Digest, Sha256};
    assert_eq!(
        diagnostic_selftest_failure(
            br#"{"phase":"probe_wait","native_stage":7,"win32":5,"child_exit":-1}"#
        ),
        Some("phase=probe_wait; native_stage=7; win32=5; child_exit=-1".to_string())
    );
    assert_eq!(
        diagnostic_selftest_failure(
            br#"{"phase":"entry","native_stage":0,"win32":0,"child_exit":null}"#
        ),
        Some("phase=entry; native_stage=0; win32=0; child_exit=unobserved".to_string())
    );
    assert_eq!(
        diagnostic_selftest_failure(
            br#"{"phase":"cleanup_fixture_cleanup_false_assert","native_stage":0,"win32":0,"child_exit":null}"#
        ),
        Some("phase=cleanup_fixture_cleanup_false_assert; native_stage=0; win32=0; child_exit=unobserved".to_string())
    );
    for rejected in [
        br#"{"phase":"cleanup_fixture_private_assert","native_stage":0,"win32":0,"child_exit":null}"#.as_slice(),
        br#"{"phase":"cleanup_fixture_setup_private","native_stage":0,"win32":0,"child_exit":null}"#,
        br#"{"phase":"private-secret-sentinel","native_stage":0,"win32":0,"child_exit":null}"#.as_slice(),
        br#"{"phase":"C:\\private\\sentinel","native_stage":0,"win32":0,"child_exit":null}"#,
        br#"{"phase":"entry","native_stage":0,"win32":0,"child_exit":null,"message":"private-secret-sentinel"}"#,
        br#"{"phase":"entry","native_stage":10,"win32":0,"child_exit":null}"#,
        br#"{"phase":"entry","native_stage":0,"win32":4294967296,"child_exit":null}"#,
        br#"{"phase":"entry","native_stage":0,"win32":0,"child_exit":2147483648}"#,
        br#"{"phase":"entry","native_stage":0,"win32":0,"child_exit":1.5}"#,
        b"private-secret-sentinel\nC:\\private\\sentinel",
    ] {
        assert_eq!(diagnostic_selftest_failure(rejected), None);
    }
    let doc = workflow("windows-diagnostic.yml");
    let inputs = triggers(&doc)["workflow_dispatch"]["inputs"]
        .as_mapping()
        .expect("fixed diagnostic inputs");
    let mut names: Vec<_> = inputs.keys().map(|key| key.as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "expected_profile_digest",
            "expected_workflow_commit",
            "request_id"
        ]
    );
    assert_eq!(doc["permissions"]["contents"].as_str(), Some("read"));
    assert_eq!(
        doc["concurrency"]["cancel-in-progress"].as_bool(),
        Some(false)
    );
    let job = &doc["jobs"]["diagnostic"];
    assert_eq!(job["runs-on"].as_str(), Some("windows-latest"));
    assert_eq!(job["timeout-minutes"].as_u64(), Some(110));
    let steps = job["steps"].as_sequence().expect("diagnostic steps");
    let first_step = steps[0]["run"]
        .as_str()
        .expect("byte-preserving checkout setup");
    assert!(first_step.contains("git config --global core.autocrlf false"));
    assert!(first_step.contains("git config --global core.eol lf"));
    let checkouts: Vec<_> = steps
        .iter()
        .filter(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|s| s.starts_with("actions/checkout@"))
        })
        .collect();
    assert_eq!(checkouts.len(), 2);
    assert_eq!(
        checkouts[0]["with"]["ref"].as_str(),
        Some("${{ github.sha }}")
    );
    assert_eq!(
        checkouts[1]["with"]["ref"].as_str(),
        Some("f351dc97c6a3ef805ecac75987dd43246b268c22")
    );
    for checkout in checkouts {
        assert_eq!(
            checkout["with"]["persist-credentials"].as_bool(),
            Some(false)
        );
    }
    let attributes = gwt_core::process::hidden_command("git")
        .current_dir(repo_root())
        .args([
            "-c",
            "core.autocrlf=true",
            "check-attr",
            "text",
            "eol",
            "--",
            ".github/workflows/windows-diagnostic.yml",
            ".github/diagnostics/windows/4777-restore-f351-v1/profile.json",
            ".github/diagnostics/windows/4777-restore-f351-v1/diagnostic.patch",
            ".github/diagnostics/windows/4777-restore-f351-v1/run.ps1",
        ])
        .output()
        .expect("read fixed-asset checkout attributes");
    assert!(attributes.status.success());
    let attributes = String::from_utf8(attributes.stdout).unwrap();
    assert_eq!(
        attributes
            .lines()
            .filter(|line| line.ends_with(": text: set"))
            .count(),
        4
    );
    assert_eq!(
        attributes
            .lines()
            .filter(|line| line.ends_with(": eol: lf"))
            .count(),
        4
    );
    let upload = steps
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|s| s.starts_with("actions/upload-artifact@"))
        })
        .expect("safe result upload");
    assert_eq!(
        upload["with"]["path"].as_str(),
        Some("${{ runner.temp }}/gwt-diagnostic-result/result.json")
    );
    let root = repo_root().join(".github/diagnostics/windows/4777-restore-f351-v1");
    let profile: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("profile.json")).unwrap()).unwrap();
    assert_eq!(
        profile["source_commit"],
        "f351dc97c6a3ef805ecac75987dd43246b268c22"
    );
    assert_eq!(
        profile["source_tree"],
        "0feeb960e85a754d0470c07fbb896f9151028602"
    );
    assert_eq!(profile["retry"], 0);
    assert_eq!(profile["providers_concurrent"], true);
    let patch = fs::read(root.join("diagnostic.patch")).unwrap();
    assert_eq!(patch.len(), 7535);
    assert_eq!(
        format!("{:x}", Sha256::digest(&patch)),
        "8cf3285aa97e628d0d52bd95924bec5ce71461302e3ada5de4daa5e39cd3fc98"
    );
    let script = fs::read_to_string(root.join("run.ps1")).unwrap();
    let publisher =
        fs::read_to_string(repo_root().join("crates/gwt/src/cli/actions/diagnostic.rs")).unwrap();
    let publisher: String = publisher.split_whitespace().collect();
    for required in [
        "SetFileAttributesW(PCWSTR(from.as_ptr()),FILE_ATTRIBUTE_NORMAL)",
        "MOVEFILE_WRITE_THROUGH|MOVEFILE_REPLACE_EXISTING",
    ] {
        assert!(
            publisher.contains(required),
            "missing private Windows publisher contract: {required}"
        );
    }
    let ci = fs::read_to_string(repo_root().join(WORKFLOWS).join(TEST_WORKFLOW)).unwrap();
    assert!(ci.contains("node scripts/ci-windows-tests.mjs run-runtime gwt test ci_contracts ci_concurrency_contract_test::windows_diagnostic_selftest_keeps_secret_sentinels_private -- --exact --test-threads=1"), "the controlled Win32 launcher SelfTest must execute in required Windows CI");
    for required in [
        "CREATE_SUSPENDED",
        "PROC_THREAD_ATTRIBUTE_HANDLE_LIST",
        "AssignProcessToJobObject",
        "TerminateJobObject",
        "ActiveProcesses",
        "EnvironmentBlock",
        "observation_started",
        "NoStartVerified",
        "SelfTest",
        "Get-SelfTestFailure",
        "Marshal.GetLastWin32Error()",
        "NativeStage",
        "Win32Error",
        "CleanupObserved",
        "Test-LaunchFailureCleanup",
        "launch_unobserved",
    ] {
        assert!(script.contains(required), "missing {required}");
    }
    for forbidden in [
        "Get-Process",
        "Stop-Process",
        "taskkill",
        "Get-ChildItem Env:",
        "Write-Host $",
        "Get-Content $raw",
        "::error::$",
    ] {
        assert!(
            !script.contains(forbidden),
            "unsafe diagnostic surface: {forbidden}"
        );
    }
}

fn diagnostic_selftest_failure(stderr: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(stderr).ok()?;
    let object = value.as_object()?;
    if object.len() != 4 {
        return None;
    }
    let phase = object.get("phase")?.as_str()?;
    let fixture_phase = phase
        .strip_prefix("cleanup_fixture_")
        .is_some_and(|fixture| {
            matches!(
                fixture,
                "bootstrap" | "init" | "add" | "commit" | "head" | "tree" | "inputs"
            ) || fixture.rsplit_once('_').is_some_and(|(scenario, step)| {
                matches!(
                    scenario,
                    "setup"
                        | "compile"
                        | "contracts"
                        | "providers"
                        | "cleanup_false"
                        | "cleanup_throw"
                        | "dispose_throw"
                        | "restore_failure"
                        | "launch_unobserved"
                        | "deadline_cancel"
                ) && matches!(step, "prepare" | "restore" | "assert" | "receipt")
            })
        });
    if !fixture_phase
        && !matches!(
            phase,
            "entry"
                | "launcher"
                | "environment"
                | "probe_spawn"
                | "probe_wait"
                | "probe_projection"
                | "failure_projection"
                | "timeout_spawn"
                | "partial_provider"
                | "cleanup_fixture"
                | "no_start"
                | "final_cleanup"
        )
    {
        return None;
    }
    let stage = object.get("native_stage")?.as_u64()?;
    if stage > 9 {
        return None;
    }
    let win32 = u32::try_from(object.get("win32")?.as_u64()?).ok()?;
    let exit = object.get("child_exit")?;
    let exit = if exit.is_null() {
        "unobserved".to_string()
    } else {
        i32::try_from(exit.as_i64()?).ok()?.to_string()
    };
    Some(format!(
        "phase={phase}; native_stage={stage}; win32={win32}; child_exit={exit}"
    ))
}

#[cfg(windows)]
#[test]
fn windows_diagnostic_selftest_keeps_secret_sentinels_private() {
    let output = gwt_core::process::hidden_command("pwsh")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
        .arg(repo_root().join(".github/diagnostics/windows/4777-restore-f351-v1/run.ps1"))
        .arg("-SelfTest")
        .env(
            "GWT_DIAGNOSTIC_SECRET_SENTINEL",
            "private-diagnostic-sentinel",
        )
        .output()
        .expect("Windows PowerShell diagnostic SelfTest");
    assert!(
        output.status.success(),
        "diagnostic SelfTest failed ({})",
        diagnostic_selftest_failure(&output.stderr).unwrap_or_else(|| "unobserved".to_string())
    );
    assert!(
        std::str::from_utf8(&output.stdout)
            .is_ok_and(|stdout| stdout.trim() == "Windows diagnostic SelfTest PASS"),
        "diagnostic SelfTest returned an invalid success marker"
    );
    assert!(output.stderr.is_empty(), "diagnostic SelfTest wrote stderr");
}

/// The `on:` block. YAML 1.1 parsers resolve the bare key `on` to `true`, so
/// both spellings are accepted.
fn triggers(doc: &Value) -> &Value {
    doc.get("on")
        .or_else(|| doc.get(Value::Bool(true)))
        .expect("every workflow declares its triggers")
}

fn triggered_by_pull_request(doc: &Value) -> bool {
    let is_pr = |event: &str| event == "pull_request" || event == "pull_request_target";
    match triggers(doc) {
        Value::String(event) => is_pr(event),
        Value::Sequence(events) => events.iter().any(|e| e.as_str().is_some_and(is_pr)),
        Value::Mapping(events) => events.keys().any(|e| e.as_str().is_some_and(is_pr)),
        other => panic!("unexpected `on` shape: {other:?}"),
    }
}

fn concurrency(name: &str, doc: &Value) -> Value {
    doc.get("concurrency").cloned().unwrap_or_else(|| {
        panic!("{name} must declare a top-level `concurrency` group (Issue #4119 AC-1)")
    })
}

fn cancel_in_progress(name: &str, block: &Value) -> bool {
    block
        .get("cancel-in-progress")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| panic!("{name}: `concurrency.cancel-in-progress` must be a boolean"))
}

fn jobs(doc: &Value) -> &serde_yaml::Mapping {
    doc.get("jobs")
        .and_then(Value::as_mapping)
        .expect("every workflow declares jobs")
}

fn job<'a>(doc: &'a Value, id: &str) -> &'a Value {
    jobs(doc)
        .get(id)
        .unwrap_or_else(|| panic!("{TEST_WORKFLOW} must keep the `{id}` job"))
}

fn needs(job: &Value) -> Vec<String> {
    match job.get("needs") {
        None => Vec::new(),
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Sequence(many)) => many
            .iter()
            .map(|n| n.as_str().expect("needs entries are job ids").to_string())
            .collect(),
        Some(other) => panic!("unexpected `needs` shape: {other:?}"),
    }
}

fn condition(job: &Value) -> String {
    match job.get("if") {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(other) => panic!("unexpected `if` shape: {other:?}"),
    }
}

/// AC-1: every workflow declares a concurrency group, so no trigger can stack
/// an unbounded number of runs for the same ref.
#[test]
fn every_workflow_declares_a_concurrency_group() {
    for (name, doc) in workflows() {
        let block = concurrency(&name, &doc);
        let group = block
            .get("group")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{name}: `concurrency.group` must be a string"));
        assert!(
            !group.trim().is_empty(),
            "{name}: concurrency group must not be empty"
        );
    }
}

/// AC-1 / Issue #5059 AC-2: product pushes still supersede the same PR's work.
/// Test classifies the source first; other workflows retain immediate per-PR
/// cancellation. Workflow/job keys keep PRs and workloads independent.
#[test]
fn pull_request_workflows_cancel_the_superseded_run_of_the_same_pr() {
    let mut checked = 0;
    for (name, doc) in workflows() {
        if !triggered_by_pull_request(&doc) {
            continue;
        }
        checked += 1;
        let block = concurrency(&name, &doc);
        let group = block.get("group").and_then(Value::as_str).unwrap_or("");
        assert!(
            group.contains("github.workflow"),
            "{name}: concurrency group must be keyed by the workflow, got {group:?}"
        );
        assert!(
            group.contains("github.event.pull_request.number"),
            "{name}: concurrency group must be keyed by the PR number, got {group:?}"
        );
        if POST_MERGE_CALLERS.contains(&name.as_str()) {
            // True for every event except a develop push, which queues
            // behind the running tree instead (see the post-merge test).
            assert_eq!(
                block.get("cancel-in-progress").and_then(Value::as_str),
                Some(PUSH_KEEPS_RUNNING),
                "{name}: pull request runs must cancel their superseded run"
            );
        } else {
            assert!(
                cancel_in_progress(&name, &block),
                "{name}: pull request runs must set cancel-in-progress: true"
            );
        }
        if name == TEST_WORKFLOW {
            assert!(
                group.contains("github.run_id"),
                "Test must not cancel an entire run before classifying base synchronization"
            );
            for (id, body) in jobs(&doc) {
                let id = id.as_str().expect("job ids are strings");
                let policy = body
                    .get("concurrency")
                    .expect("Test jobs must bound their own workload");
                let key = policy.get("group").and_then(Value::as_str).unwrap_or("");
                assert!(
                    key.contains("github.workflow")
                        && key.contains("github.event.pull_request.number")
                );
                assert!(key.ends_with(id), "job groups must be independent: {id}");
                if id == "source-sync" {
                    assert!(
                        cancel_in_progress(id, policy),
                        "short classifiers remain replaceable"
                    );
                } else {
                    assert!(needs(body).iter().any(|need| need == "source-sync"));
                    assert_eq!(
                        policy.get("cancel-in-progress").and_then(Value::as_str),
                        Some("${{ needs.source-sync.outputs.cancel_running == 'true' }}"),
                        "{id}: cancel proven product pushes or duplicate source; preserve changed base trees and unknown history"
                    );
                }
            }
        }
    }
    assert!(checked >= 5, "expected the PR workflows (test, build, lint, auto-merge, pr-source-check), found {checked}");
}

/// Whether the workflow's `pull_request` trigger targets `develop`.
fn gates_develop_pull_requests(doc: &Value) -> bool {
    triggers(doc)
        .get("pull_request")
        .and_then(|event| event.get("branches"))
        .and_then(Value::as_sequence)
        .is_some_and(|branches| branches.iter().any(|b| b.as_str() == Some("develop")))
}

/// Issue #5169 AC-1: strict=false permits combinations that were never tested
/// together before merge. Run the same gates on the resulting develop tree.
#[test]
fn required_ci_workflows_run_on_develop_pushes() {
    let release = workflow(RELEASE_WORKFLOW);
    for name in POST_MERGE_CALLERS {
        let doc = workflow(name);
        let (id, _) = CANDIDATE_CHECKS
            .iter()
            .find(|(_, file)| file == name)
            .unwrap();
        assert!(
            triggers(&doc).get("push").is_none() && triggers(&doc).get("workflow_call").is_some(),
            "{name}: the release run already runs it for the develop push"
        );
        assert_eq!(
            job(&release, id)["uses"].as_str(),
            Some(format!("./.github/workflows/{name}").as_str())
        );
        for (id, body) in jobs(&doc) {
            let condition = condition(body);
            assert!(
                !condition.contains("github.event_name") || condition.contains("push"),
                "{name}/{id:?}: an event condition must not skip post-merge CI"
            );
            assert!(
                !condition.contains("github.event_name != 'push'"),
                "{name}/{id:?}: post-merge CI runs every job"
            );
        }
    }
}

/// pr-ci-throughput FR-024 / AC-026: installations update themselves to a
/// release candidate, so it is published only after the checks that a develop
/// pull request skips have passed on the merged tree.
#[test]
fn a_release_candidate_waits_for_the_checks_pull_requests_skip() {
    let release = workflow(RELEASE_WORKFLOW);
    let upload = job(&release, "upload-release");
    let gate = condition(upload);
    assert!(gate.contains("needs.create-tag.outputs.prerelease != 'true' ||"));
    for build in ["build-gwt", "build-msi", "build-dmg"] {
        // `!cancelled()` replaces the implicit success(), so every build has
        // to be named.
        assert!(gate.contains(&format!("needs.{build}.result == 'success' &&")));
        assert!(needs(upload).iter().any(|need| need == build));
    }
    let mut groups = Vec::new();
    for (id, file) in CANDIDATE_CHECKS {
        let check = job(&release, id);
        if *id != "verify-lint" {
            assert_eq!(
                condition(check),
                "needs.create-tag.outputs.prerelease == 'true'"
            );
        } else {
            // It runs after the build checks, so that it takes no macOS runner
            // from them, and also when they failed.
            assert_eq!(
                condition(check),
                "${{ !cancelled() && needs.create-tag.outputs.prerelease == 'true' }}"
            );
            assert!(needs(check).iter().any(|need| need == "verify-build"));
        }
        assert!(needs(check).iter().any(|need| need == "create-tag"));
        assert!(check.get("continue-on-error").is_none());
        assert_eq!(
            check["permissions"]["contents"].as_str(),
            Some("read"),
            "{id}: the checks must not inherit the release run's write access"
        );
        assert!(gate.contains(&format!("needs.{id}.result == 'success'")));
        assert!(needs(upload).iter().any(|need| need == id));

        // Called workflows share the caller's `github.workflow`. Without a
        // literal of their own they would cancel each other's pending run.
        let called = workflow(file);
        let policy = concurrency(file, &called);
        let group = policy["group"].as_str().unwrap();
        let prefix = group.split("${{").next().unwrap().to_string();
        assert!(
            !prefix.is_empty() && !groups.contains(&prefix),
            "{file}: {group:?}"
        );
        groups.push(prefix);

        // They upload to the run whose gwt-* artifacts become release assets.
        for (job_id, body) in jobs(&called) {
            for step in body["steps"].as_sequence().into_iter().flatten() {
                if step["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.starts_with("actions/upload-artifact@"))
                {
                    assert!(
                        !step["with"]["name"].as_str().unwrap().starts_with("gwt-"),
                        "{file}/{job_id:?}: the artifact would be published as a release asset"
                    );
                }
            }
        }
    }
    let download = upload["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/download-artifact@"))
        })
        .unwrap();
    assert_eq!(download["with"]["pattern"].as_str(), Some("gwt-*"));
}

/// pr-ci-throughput FR-026 / AC-029: a develop pull request that changes no
/// frontend file skips the browser suite. Only the literal `false` skips, so
/// a failed or conservative classification measures.
#[test]
fn an_unrelated_change_skips_only_the_checks_it_cannot_affect() {
    let doc = workflow(TEST_WORKFLOW);
    let gate = job(&doc, CHANGES_JOB);
    for surface in ["python", "webview", "screen"] {
        assert_eq!(
            gate["outputs"][surface].as_str(),
            Some(format!("${{{{ steps.classify.outputs.{surface} }}}}").as_str())
        );
    }
    let script = run_scripts(gate);
    assert!(script.contains(
        "python3 scripts/ci_changed_surface.py <<<\"$files\" | tee -a \"$GITHUB_OUTPUT\""
    ));
    let frontend = job(&doc, "test-frontend");
    let mut conditional = Vec::new();
    for step in frontend["steps"].as_sequence().unwrap() {
        let condition = step["if"].as_str().unwrap_or_default();
        if condition.contains("source-sync") {
            conditional.push(step["name"].as_str().unwrap());
            assert_eq!(
                condition,
                "${{ github.base_ref != 'develop' || \
                 needs.source-sync.outputs.webview != 'false' || \
                 contains(github.event.pull_request.body, 'Headed Evidence: CI') }}"
            );
        }
    }
    assert_eq!(conditional, ["Measure headless WebView E2E"]);
}

/// The protected check is a small job after the browser run, so a review that
/// comes late runs only that job again. It must still require the suite's
/// success, and a review of the same run, evidence attempt and head.
#[test]
fn a_late_visual_review_does_not_run_the_browsers_again() {
    let doc = workflow(TEST_WORKFLOW);
    let suite = job(&doc, "test-frontend");
    assert_eq!(
        suite["outputs"]["evidence_attempt"].as_str(),
        Some("${{ steps.retained-evidence.outputs.attempt }}")
    );
    assert!(!run_scripts(suite).contains("Agent Visual Check"));

    let review = job(&doc, "webview-review");
    assert_eq!(
        review["name"].as_str(),
        Some("Test (Frontend + WebView E2E)")
    );
    assert_eq!(needs(review), ["source-sync", "test-frontend"]);
    let steps = review["steps"].as_sequence().unwrap();
    assert_eq!(
        steps[0]["env"]["SUITE_RESULT"].as_str(),
        Some("${{ needs.test-frontend.result }}")
    );
    assert!(steps[0]["run"]
        .as_str()
        .unwrap()
        .contains("test \"$SUITE_RESULT\" = success"));
    for step in steps {
        assert!(step.get("continue-on-error").is_none());
    }
    let record = &steps[2];
    assert_eq!(
        record["env"]["EVIDENCE_ATTEMPT"].as_str(),
        Some("${{ needs.test-frontend.outputs.evidence_attempt }}")
    );
    let script = record["run"].as_str().unwrap();
    for part in [
        // Issue #9937: the run is headless and is named so. The line that an
        // earlier gwt taught still counts.
        "expected=\"Agent Visual Check: pass (headless CI $GITHUB_RUN_ID/$EVIDENCE_ATTEMPT, $PR_HEAD)\"",
        "earlier=\"Agent Visual Check: pass (headed CI $GITHUB_RUN_ID/$EVIDENCE_ATTEMPT, $PR_HEAD)\"",
        "index($expected) != null or index($earlier) != null",
        "test -n \"$EVIDENCE_ATTEMPT\"",
        ".user.login == $author",
    ] {
        assert!(script.contains(part), "missing: {part}");
    }
}

/// pr-ci-throughput FR-037 / AC-040 (Issue #9104): a develop pull request that
/// changes a screen and does not say how its look was checked does not merge.
#[cfg(unix)]
#[test]
fn a_screen_change_without_a_record_of_the_visual_check_does_not_merge() {
    use std::os::unix::fs::PermissionsExt;

    let doc = workflow(TEST_WORKFLOW);
    let review = job(&doc, "webview-review");
    let step = &review["steps"][1];
    assert_eq!(
        step["name"].as_str(),
        Some("Require a record of the visual check")
    );
    assert_eq!(
        step["if"].as_str(),
        Some(
            "${{ github.event_name == 'pull_request' && github.base_ref == 'develop' && \
             needs.source-sync.outputs.screen != 'false' }}"
        )
    );
    assert!(step.get("continue-on-error").is_none());

    // The body the run started with, and the body as it stands now.
    let temp = tempfile::tempdir().unwrap();
    let gh = temp.path().join("gh");
    fs::write(
        &gh,
        "#!/bin/sh\n[ \"$1\" = api ] && [ \"$2\" = repos/owner/repo/issues/1 ] || exit 1\nprintf '%s\\n' \"${BODY_NOW?}\"\n",
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        temp.path().display(),
        std::env::var("PATH").unwrap()
    );
    let run_gate = |started: &str, now: Option<&str>| {
        gwt_core::process::hidden_command("bash")
            .args(["-e", "-o", "pipefail", "-c", step["run"].as_str().unwrap()])
            .env("PATH", &path)
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env("PR_NUMBER", "1")
            .env("PR_BODY", started)
            .env_remove("BODY_NOW")
            .envs(now.map(|body| ("BODY_NOW", body)))
            .output()
            .unwrap()
    };
    for body in [
        "Summary\r\nAgent Visual Check: pass (WebKit, 390px and 1280px)\r\n",
        "- Agent Visual Check: pass",
        "**Agent Visual Check:** n/a (only the order of requests changes)",
        "**Agent Visual Check**: n/a（見える所は変わらない）",
        "`Agent Visual Check: pass (WebKit)`",
        "- [x] Agent Visual Check: pass（390px と 1280px）",
    ] {
        assert!(run_gate("", Some(body)).status.success(), "refused: {body}");
    }
    for body in [
        "",
        "Summary only",
        "Agent Visual Check: pending (CI headed)",
        "Agent Visual Check: fail (the button is cut off)",
        "Agent Visual Check: n/a",
        "Agent Visual Check: n/a ( )",
        "Agent Visual Check: n/a (missing closing parenthesis",
        "Agent Visual Check: pass (Chromium) pending confirmation",
        "Agent Visual Check: pass | fail(<reason>) | n/a (no UI surface)",
        "Agent Visual Check: passing is still pending",
        "We did the Agent Visual Check: pass",
        // The images were not asked for when the run started.
        "Headed Evidence: CI",
    ] {
        let output = run_gate("", Some(body));
        assert!(!output.status.success(), "accepted: {body}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("Add the line"));
    }
    let read_failure = run_gate("", None);
    assert!(!read_failure.status.success());
    assert!(String::from_utf8_lossy(&read_failure.stdout)
        .contains("Could not read the current pull request body"));

    // The next step then waits for the review of the images.
    let delegated = "Headed Evidence: CI\r\nAgent Visual Check: pending (CI headed)\r\n";
    assert!(run_gate(delegated, None).status.success());

    // PR #9994 put both lines in a list. Editing the live body afterward
    // cannot supply a delegation missing from the event that started the run.
    let listed = "- Headed Evidence: CI\n- Agent Visual Check: pending (CI headed)\n";
    for current in [listed, delegated] {
        let output = run_gate(listed, Some(current));
        assert_eq!(output.status.code(), Some(1), "accepted: {current}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("Add the line"));
    }
}

/// pr-ci-throughput FR-023 / AC-025: the exact jobs a develop pull request
/// runs. Everything else skips there, under its protected name, and only
/// there: a pull request to main and the release candidate run it.
#[test]
fn a_develop_pull_request_runs_only_the_checks_that_stop_changes() {
    let expected: &[(&str, &[&str])] = &[
        ("build.yml", &[]),
        ("lint.yml", &["audit", "lint"]),
        (
            "test.yml",
            &[
                "source-sync",
                "test-python-runner",
                "test-frontend",
                "webview-review",
            ],
        ),
        ("coverage.yml", &["rust-coverage"]),
    ];
    // They run only after a job that skips, or decide whether others may skip.
    let follow = [
        SPECS_GATE_JOB,
        "report-post-merge-failure",
        "test-windows-core-stability",
        "test-windows-index-stability",
    ];
    for (file, expected) in expected {
        let doc = workflow(file);
        let mut running = Vec::new();
        for (id, body) in jobs(&doc) {
            let id = id.as_str().unwrap();
            if follow.contains(&id) {
                continue;
            }
            let condition = condition(body);
            if id == "test-python-runner" {
                // FR-026: skipped only when the change cannot affect it.
                assert!(condition.contains(
                    "(github.base_ref != 'develop' || needs.source-sync.outputs.python != 'false')"
                ));
                running.push(id);
            } else if condition.contains(CANDIDATE_ONLY) {
                continue;
            } else if condition.contains("github.base_ref") {
                assert!(
                    condition == format!("${{{{ {NOT_A_DEVELOP_PULL_REQUEST} }}}}")
                        || condition.contains(&format!("() && {NOT_A_DEVELOP_PULL_REQUEST} && "))
                        || (id == "check-windows"
                            && condition
                                .contains(&format!("() && {UNLESS_A_DEPENDENCY_UPDATE} && "))),
                    "{file}/{id}: only a develop pull request may skip it, got {condition:?}"
                );
            } else {
                running.push(id);
            }
        }
        assert_eq!(running, *expected, "{file}");
    }
}

/// Issue #5170: one gate job classifies both the synchronization and the
/// changed files, so every gated job is enqueued with the rest of the run. The
/// classify step runs even when the history comparison fails, so the
/// path filter stays independent of it.
#[test]
fn the_test_workflow_has_one_gate_job_that_classifies_changed_files() {
    let doc = workflow(TEST_WORKFLOW);
    assert!(
        doc["jobs"].get("changes").is_none(),
        "{TEST_WORKFLOW}: a separate `changes` gate job re-queues the jobs that read it"
    );
    let gate = job(&doc, CHANGES_JOB);
    assert_eq!(gate["runs-on"].as_str(), Some("ubuntu-slim"));
    assert_eq!(gate["timeout-minutes"].as_u64(), Some(5));
    for permission in ["contents", "actions"] {
        assert_eq!(gate["permissions"][permission].as_str(), Some("read"));
    }
    assert_eq!(
        gate["permissions"]["pull-requests"].as_str(),
        Some("read"),
        "{TEST_WORKFLOW}: the classifier reads the pull request's files"
    );
    for output in [
        "base_only",
        "cancel_running",
        "docs_only",
        "agent_launch_changed",
    ] {
        assert!(
            gate["outputs"].get(output).is_some(),
            "{TEST_WORKFLOW}: `{CHANGES_JOB}` must publish `{output}`"
        );
    }
    assert_eq!(
        gate["outputs"]["cancel_running"].as_str(),
        Some("${{ steps.relation.outputs.cancel_running }}")
    );
    let steps = gate["steps"].as_sequence().unwrap();
    let relation = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("relation"))
        .unwrap();
    let classify = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("classify"))
        .unwrap();
    assert!(relation < classify);
    assert_eq!(
        steps[classify]["if"].as_str(),
        Some("${{ !cancelled() }}"),
        "{TEST_WORKFLOW}: classification must not depend on the history comparison"
    );
    assert_ne!(steps[classify]["continue-on-error"].as_bool(), Some(true));
}

/// Issue #5169 AC-1: push runs have no PR files API; classify their own diff.
#[test]
fn changed_files_on_develop_push_use_the_push_commit_range() {
    let doc = workflow(TEST_WORKFLOW);
    let steps = job(&doc, CHANGES_JOB)["steps"].as_sequence().unwrap();
    let classify = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("classify"))
        .unwrap();
    let env = serde_yaml::to_string(&classify["env"]).unwrap();
    assert!(env.contains("github.event.before"));
    assert!(env.contains("github.event.after"));
    let script = classify["run"].as_str().unwrap();
    assert!(
        script.contains("push") && script.contains("PUSH_BASE") && script.contains("PUSH_HEAD")
    );
}

/// Issue #5170: a pending develop push run can be replaced before it starts
/// (one group per workflow). The next run must classify everything since the
/// last pushed tree this workflow ran to completion, or a product push
/// replaced by a docs-only push would lose its Windows E2E checks.
/// `scripts/test_ci_push_range.py` pins the selection itself.
#[test]
fn a_replaced_develop_push_stays_in_the_changed_file_classification() {
    let doc = workflow(TEST_WORKFLOW);
    let steps = job(&doc, CHANGES_JOB)["steps"].as_sequence().unwrap();
    let history = steps
        .iter()
        .position(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("ci-push-runs.json") && run.contains("event=push"))
        })
        .expect("the gate job must read this workflow's push run history");
    assert_eq!(
        steps[history]["if"].as_str(),
        Some("github.event_name == 'push'")
    );
    assert_eq!(
        steps[history]["continue-on-error"].as_bool(),
        Some(true),
        "{TEST_WORKFLOW}: an unreadable history must fall back, not fail the gate"
    );
    let classify = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("classify"))
        .unwrap();
    assert!(history < classify);
    let script = steps[classify]["run"].as_str().unwrap();
    assert!(
        script.contains("scripts/ci_push_range.py") && script.contains("ci-push-runs.json"),
        "{TEST_WORKFLOW}: push classification must start from the last completed push tree"
    );
    assert!(
        script.contains("git diff --name-only --no-renames \"$push_base\" \"$PUSH_HEAD\""),
        "{TEST_WORKFLOW}: the classified range must use the selected base"
    );
    assert!(
        script.contains("conservative=true") && script.contains("docs_only=false"),
        "{TEST_WORKFLOW}: an unknown base must not let the path filter skip jobs"
    );
    assert!(
        repo_root().join("scripts/test_ci_push_range.py").is_file(),
        "the base selection needs its own behavioural tests"
    );
}

/// Issue #5170 (2026-12-09): 71 of 136 queued runs were develop pushes, 17-19
/// per workflow, because each pushed tree had its own group. One group per
/// workflow keeps the running tree and only the newest pending one: GitHub
/// replaces an older pending run of the group. The running tree is never
/// cancelled, so a merge stream cannot starve post-merge detection, and the
/// newest tree contains every push it replaced.
#[test]
fn develop_pushes_keep_one_running_and_one_pending_run_per_workflow() {
    for name in POST_MERGE_CALLERS {
        let doc = workflow(name);
        let policy = concurrency(name, &doc);
        let group = policy["group"].as_str().unwrap();
        assert!(
            group.contains("github.event_name == 'push' && 'push'"),
            "{name}: develop pushes must share one group per workflow, got {group:?}"
        );
        assert!(
            !group.contains("github.sha"),
            "{name}: a per-commit group stacks one run per merge, got {group:?}"
        );
        assert_eq!(
            policy.get("cancel-in-progress").and_then(Value::as_str),
            Some(PUSH_KEEPS_RUNNING),
            "{name}: a newer push must not cancel the develop tree under test"
        );
    }
}

/// Work admitted for one pushed tree stays independent of other trees: the
/// workflow group above bounds admission, not these.
#[test]
fn admitted_post_merge_work_is_keyed_by_its_own_tree() {
    let report = workflow("post-merge-ci.yml");
    let policy = concurrency("post-merge-ci.yml", &report);
    assert!(
        policy["group"].as_str().unwrap().contains("github.sha"),
        "post-merge-ci.yml: push trees need independent groups"
    );
    let doc = workflow(TEST_WORKFLOW);
    for (_, body) in jobs(&doc) {
        let group = body["concurrency"]["group"].as_str().unwrap();
        assert!(group.contains("github.event_name == 'push'") && group.contains("github.sha"));
    }
}

/// Issue #5169 AC-2: a develop failure must have a durable notification target.
#[test]
fn post_merge_failures_are_reported_to_a_bug_issue() {
    let doc = workflow("post-merge-ci.yml");
    // The default branch is main. A workflow_run listener added to develop
    // cannot report anything until release, so call from the tested tree.
    assert!(triggers(&doc).get("workflow_call").is_some());
    for name in POST_MERGE_CALLERS {
        let caller = workflow(name);
        let report = job(&caller, "report-post-merge-failure");
        let guard = condition(report);
        assert!(guard.contains("github.event_name == 'push'") && guard.contains("failure()"));
        assert_eq!(
            report["uses"].as_str(),
            Some("./.github/workflows/post-merge-ci.yml")
        );
        // Inside the release run `github.workflow` is Release for all three.
        assert_eq!(report["with"]["check"], caller["name"], "{name}");
        for (id, _) in jobs(&caller) {
            let id = id.as_str().unwrap();
            if id != "report-post-merge-failure" {
                assert!(
                    needs(report).iter().any(|dependency| dependency == id),
                    "{name}: {id} failures must reach the reporter"
                );
            }
        }
    }
    let report = job(&doc, "report-failure");
    assert_eq!(report["permissions"]["issues"].as_str(), Some("write"));
    let script = serde_yaml::to_string(&report["steps"]).unwrap();
    assert!(script.contains("gh issue create") && script.contains("--label bug"));
    assert!(script.contains("gh issue comment") && script.contains("RUN_URL"));
}

/// Issue #4872: develop lands through a GitHub merge queue, which re-tests each
/// pull request on the latest base under a `merge_group` event. A required
/// check that no workflow reports for that event stays pending forever and
/// nothing lands, so every workflow that gates a develop pull request must run
/// for the queue too — and no job in it may be conditioned on the
/// `pull_request` event alone, because a job skipped that way reports Success
/// and the queue would land a change the check never looked at.
#[test]
fn develop_pull_request_workflows_also_run_for_the_merge_queue() {
    let mut checked = 0;
    for (name, doc) in workflows() {
        if !gates_develop_pull_requests(&doc) {
            continue;
        }
        checked += 1;
        assert!(
            triggers(&doc).get("merge_group").is_some(),
            "{name}: a workflow that gates develop pull requests must also trigger on `merge_group`"
        );
        for (id, body) in jobs(&doc) {
            let id = id.as_str().expect("job ids are strings");
            if id == "report-post-merge-failure" {
                // Notifications are for failed push runs, not merge-queue gates.
                continue;
            }
            if id == SPECS_GATE_JOB {
                // Not a check: it only decides whether others may skip. When
                // it skips for the queue, every job reading it runs.
                continue;
            }
            let condition = condition(body);
            assert!(
                !condition.contains("github.event_name")
                    || condition.contains("merge_group")
                    || condition.contains("github.event_name != 'push'"),
                "{name}: job `{id}` is limited by event name and skips the merge queue, got {condition:?}"
            );
        }
    }
    assert!(
        checked >= 3,
        "expected the develop PR workflows (test, build, lint), found {checked}"
    );
}

/// Issue #4872: a merge group has no pull request number, so the classifier
/// cannot ask the pulls API which files changed. Without its own source the
/// step fails on every queue run and the jobs that read its outputs stop
/// meaning what they mean on a pull request. The group's files come from its
/// diff against the commit it was built on.
#[test]
fn the_changed_file_classifier_reads_a_merge_group_from_its_own_diff() {
    let doc = workflow(TEST_WORKFLOW);
    let step = job(&doc, CHANGES_JOB)
        .get("steps")
        .and_then(Value::as_sequence)
        .and_then(|steps| {
            steps
                .iter()
                .find(|step| step.get("id").and_then(Value::as_str) == Some("classify"))
        })
        .unwrap_or_else(|| {
            panic!("{TEST_WORKFLOW}: `{CHANGES_JOB}` must keep the `classify` step")
        });
    let env = serde_yaml::to_string(step.get("env").unwrap_or(&Value::Null)).unwrap_or_default();
    for sha in [
        "github.event.merge_group.base_sha",
        "github.event.merge_group.head_sha",
    ] {
        assert!(
            env.contains(sha),
            "{TEST_WORKFLOW}: the `classify` step must receive `{sha}`"
        );
    }
    let script = step.get("run").and_then(Value::as_str).unwrap_or("");
    assert!(
        script.contains("merge_group") && script.contains("git diff --name-only"),
        "{TEST_WORKFLOW}: the `classify` step must diff the merge group instead of asking for a PR's files"
    );
}

/// Issue #8213: a release run in flight is never cancelled. The build takes
/// longer than the usual gap between merges, so cancelling it on every push
/// left develop without a finished candidate. GitHub keeps one pending run per
/// group, the newest, whose tree contains every push that waited.
#[test]
fn release_workflow_finishes_the_run_in_flight() {
    let doc = workflow(RELEASE_WORKFLOW);
    let block = concurrency(RELEASE_WORKFLOW, &doc);
    assert!(
        !cancel_in_progress(RELEASE_WORKFLOW, &block),
        "{RELEASE_WORKFLOW}: cancel-in-progress must be false"
    );
}

/// AC-2: the gate job classifies the PR once and exposes `docs_only`; the
/// heavy non-required jobs depend on it and skip when the PR only touches
/// documentation. The condition is written with `!cancelled()` so a failed
/// classification (for example an API error) falls open to running the jobs,
/// never to silently skipping them.
#[test]
fn docs_only_changes_skip_the_optional_heavy_windows_jobs() {
    let doc = workflow(TEST_WORKFLOW);
    let changes = job(&doc, CHANGES_JOB);
    let output = changes
        .get("outputs")
        .and_then(|outputs| outputs.get("docs_only"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            panic!("{TEST_WORKFLOW}: `{CHANGES_JOB}` must expose the `docs_only` output")
        });
    assert!(
        output.contains("steps.") && output.contains("outputs.docs_only"),
        "{TEST_WORKFLOW}: `docs_only` must be wired from a step output, got {output:?}"
    );

    for id in DOCS_SKIPPABLE_JOBS {
        let gated = job(&doc, id);
        assert!(
            needs(gated).iter().any(|n| n == CHANGES_JOB),
            "{TEST_WORKFLOW}: `{id}` must declare `needs: {CHANGES_JOB}`"
        );
        let condition = condition(gated);
        assert!(
            condition.contains(&format!("{DOCS_ONLY_OUTPUT} != 'true'")),
            "{TEST_WORKFLOW}: `{id}` must skip when `{DOCS_ONLY_OUTPUT}` is 'true', got {condition:?}"
        );
        assert!(
            condition.contains("!cancelled()"),
            "{TEST_WORKFLOW}: `{id}` must fall open with `!cancelled()` when classification fails, got {condition:?}"
        );
    }
}

/// AC-2: the path filter must not change what branch protection gates on.
/// Every required check still exists under its protected name, and none of
/// them conditions on the path filter.
#[test]
fn required_checks_are_never_gated_by_the_path_filter() {
    let mut seen = Vec::new();
    for (file, doc) in workflows() {
        for (id, body) in jobs(&doc) {
            let id = id.as_str().expect("job ids are strings");
            let display = body.get("name").and_then(Value::as_str).unwrap_or(id);
            if !REQUIRED_CHECKS.contains(&display) {
                continue;
            }
            seen.push(display.to_string());
            assert!(
                !condition(body).contains("outputs.docs_only"),
                "{file}: required check `{display}` (job `{id}`) must not condition on the path filter"
            );
        }
    }
    let mut missing: Vec<&str> = REQUIRED_CHECKS
        .iter()
        .copied()
        .filter(|required| !seen.iter().any(|s| s == required))
        .collect();
    missing.sort();
    assert!(
        missing.is_empty(),
        "every develop required status check must still be produced by a workflow job; missing: {missing:?}"
    );
}

// ---------------------------------------------------------------------------
// specs/ci/pr-ci-throughput.md FR-020..FR-022 (Issue #5170): a change that
// touches only spec Markdown runs the spec checks and skips the jobs that
// never read a spec file. 51 of 200 merged pull requests were such changes
// and each ran 37 jobs for 276 runner minutes (median of 12, 2026-12-10).
// ---------------------------------------------------------------------------

const SPECS_ONLY_SCRIPT: &str = "scripts/ci_specs_only.py";
const SPECS_GATE_JOB: &str = "specs-only";
/// Deciding from the file list needs a runner. Among pull requests only one
/// titled as a spec change pays for it; every other pull request resolves the
/// gate as skipped at once, so its jobs do not queue behind a gate (a queue
/// hop cost a median of 59 minutes on 2026-12-09).
const SPECS_TITLE_PREFILTER: &str = "startsWith(github.event.pull_request.title, 'docs(specs)')";
/// A develop push gates no merge, so the gate job always decides for it: 16
/// of 34 Lint, 9 of 27 Build and 10 of 28 Coverage push runs that completed
/// between 2026-12-09T20:34Z and 2026-12-10T12:13Z covered spec files only
/// and still ran the skipped jobs (medians of 12.8, 23.8 and 48.1 runner
/// minutes a run; 875 in total, 262 of them on macOS).
const SPECS_GATE_ADMISSION: &str =
    "github.event_name == 'push' || startsWith(github.event.pull_request.title, 'docs(specs)')";

/// The workflows with a gate job that also decides for a develop push, from
/// the history of their own push runs.
const SPECS_GATE_PUSH_HISTORY: &[&str] = &["lint.yml", "build.yml"];

/// `(workflow, gate job, jobs that skip on a specs-only change)`.
const SPECS_SKIPPED_JOBS: &[(&str, &str, &[&str])] = &[
    (
        "test.yml",
        CHANGES_JOB,
        &[
            "test",
            "test-linux-infrastructure",
            "test-linux-live",
            "test-linux-live-gwt",
            "test-rust-required",
            "test-python-runner",
            "test-windows-core-build",
            "test-windows-index-e2e",
            "test-windows-rust",
            "test-windows-rust-lib",
            "test-windows-warm",
            "test-windows-required",
            "test-windows-agent-launch-e2e",
            "test-frontend",
            "webview-review",
        ],
    ),
    ("lint.yml", SPECS_GATE_JOB, &["audit", "lint-macos"]),
    (
        "build.yml",
        SPECS_GATE_JOB,
        &["build", "check-windows", "check-macos"],
    ),
    ("coverage.yml", SPECS_GATE_JOB, &["rust-coverage"]),
];

/// Files allowed to mention `specs/`. The spec checks (`validate-specs` and
/// `spec-bindings`, both in the always-running
/// `Clippy & Rustfmt` job) are the only readers of the repository's spec
/// files; the rest name another project's directory, a retired path in a comment
/// or a request that a test sorts. A new entry means a new reader: keep its job running on
/// specs-only changes before listing it.
const SPECS_PATH_MENTIONS: &[&str] = &[
    // Its push filter alone.
    ".github/workflows/coverage-cache.yml",
    ".github/workflows/lint.yml",
    ".github/workflows/spec-version-notice.yml",
    "crates/gwt-core/runtime/chroma_index_runner.py",
    "crates/gwt-core/runtime/test_chroma_index_runner.py",
    "crates/gwt-core/runtime/tests/test_search_match_mode.py",
    "crates/gwt-git/src/repository.rs",
    "crates/gwt-github/src/migration.rs",
    "crates/gwt-skills/src/lib.rs",
    "crates/gwt-skills/src/pm_guidance.rs",
    "crates/gwt-spec-links/src/change.rs",
    "crates/gwt-spec-links/src/lib.rs",
    "crates/gwt-spec-links/src/main.rs",
    "crates/gwt-spec-links/src/reference.rs",
    "crates/gwt-spec-links/src/spec.rs",
    "crates/gwt-spec-links/src/spec_file.rs",
    "crates/gwt-spec-links/src/statement.rs",
    "crates/gwt-spec-links/tests/edit_test.rs",
    "crates/gwt-spec-links/tests/merge_test.rs",
    "crates/gwt-spec-links/tests/change_test.rs",
    "crates/gwt-spec-links/tests/check_test.rs",
    "crates/gwt-spec-links/tests/links_test.rs",
    "crates/gwt-spec-links/tests/spec_file_test.rs",
    "crates/gwt/playwright/tests/index-status.spec.ts",
    "crates/gwt/playwright/tests/project-specs.spec.ts",
    "crates/gwt/src/app_runtime/tests/project_specs_tests.rs",
    "crates/gwt/src/cli/action_obligation.rs",
    "crates/gwt/src/cli/hook/action_obligation_stop_check.rs",
    "crates/gwt/src/cli/hook/design_source_guard.rs",
    "crates/gwt/src/cli/hook/spec_decision_guard.rs",
    "crates/gwt/src/cli/issue.rs",
    "crates/gwt/src/cli/spec_code.rs",
    "crates/gwt/src/cli/spec_code/file.rs",
    "crates/gwt/src/index_search.rs",
    "crates/gwt/src/issue_cache.rs",
    "crates/gwt/src/knowledge_bridge.rs",
    "crates/gwt/src/project_specs.rs",
    "crates/gwt/src/spec_assignments.rs",
    "crates/gwt/src/spec_code.rs",
    "crates/gwt/tests/ci_concurrency_contract_test.rs",
    "crates/gwt/tests/hook_exit_codes_test.rs",
    "crates/gwt/tests/hook_types_test.rs",
    "crates/gwt/web/__tests__/index-settings-panel.test.mjs",
    "crates/gwt/web/__tests__/index-status-controller.test.mjs",
    "crates/gwt/web/__tests__/project-specs.test.mjs",
    "crates/gwt/web/__tests__/surface-naming.test.mjs",
    "crates/gwt/web/notification-center.js",
    "crates/gwt/web/project-index-search-surface.js",
    "crates/gwt/web/react/islands.js",
    // Reads every file, in a step of the Lint job that runs on any change.
    "scripts/check-hidden-characters.mjs",
    "scripts/ci_specs_only.py",
    "scripts/format-specs.mjs",
    "scripts/release_spec_evidence.mjs",
    "scripts/release_spec_evidence.test.mjs",
    "scripts/spec-bindings.mjs",
    "scripts/spec-bindings.test.mjs",
    "scripts/spec-file.mjs",
    "scripts/spec-file.test.mjs",
    "scripts/spec_version_notice.mjs",
    "scripts/spec_version_notice.test.mjs",
    "scripts/test_ci_specs_only.py",
    "scripts/test_release_candidate.py",
    "scripts/validate-specs.mjs",
    "scripts/validate-specs.test.mjs",
];

/// `required_status_checks.contexts` of develop on 2026-12-30
/// (`gh api repos/akiojin/gwt/branches/develop/protection`).
const PROTECTED_CONTEXTS: &[&str] = &[
    "Clippy & Rustfmt",
    "Test (Rust)",
    "Build",
    "Test (Python runner)",
    "Test (Rust, Windows)",
    "Cargo Deny (advisories + sources)",
    "Check (Windows)",
    "Check (macOS)",
    "Test (Windows agent launch)",
    "coverage / Rust Coverage",
    "Test (Frontend + WebView E2E)",
];

fn run_scripts(job: &Value) -> String {
    job.get("steps")
        .and_then(Value::as_sequence)
        .map(|steps| {
            steps
                .iter()
                .filter_map(|step| step.get("run").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// FR-021 / AC-023 (2): the skipped jobs read the gate's decision and run
/// unless it is the literal `true`, so a failed or skipped gate runs them.
#[test]
fn a_specs_only_change_skips_the_jobs_that_never_read_a_spec() {
    for (file, gate, skipped) in SPECS_SKIPPED_JOBS {
        let doc = workflow(file);
        let output = format!("needs.{gate}.outputs.specs_only != 'true'");
        for id in *skipped {
            let gated = jobs(&doc)
                .get(*id)
                .unwrap_or_else(|| panic!("{file} must keep the `{id}` job"));
            assert!(
                needs(gated).iter().any(|need| need == gate),
                "{file}: `{id}` must declare `needs: {gate}`"
            );
            let condition = condition(gated);
            assert!(
                condition.contains(&output),
                "{file}: `{id}` must skip only when `{output}` is false, got {condition:?}"
            );
            assert!(
                condition.contains("!cancelled()") || condition.contains("always()"),
                "{file}: `{id}` must still run when `{gate}` fails or is skipped, got {condition:?}"
            );
            // Outside test.yml the decision is the whole condition: one more
            // clause on the gate's result would skip a required check, and so
            // pass it, when the gate fails.
            if *gate == SPECS_GATE_JOB {
                let status = match *id {
                    "audit" | "rust-coverage" => "!cancelled()".to_string(),
                    // FR-023: a dependency update can break Windows alone.
                    "check-windows" => format!("!cancelled() && {UNLESS_A_DEPENDENCY_UPDATE}"),
                    "lint-macos" => format!("!cancelled() && {CANDIDATE_ONLY}"),
                    // FR-023: skipped on every develop pull request.
                    _ => format!("!cancelled() && {NOT_A_DEVELOP_PULL_REQUEST}"),
                };
                assert_eq!(
                    condition,
                    format!("${{{{ {status} && {output} }}}}"),
                    "{file}: `{id}` must read nothing of `{gate}` but its decision"
                );
            }
        }
    }
    for (file, doc) in workflows() {
        for (id, body) in jobs(&doc) {
            assert!(
                !condition(body).contains("specs_only == 'true'"),
                "{file}: `{id:?}` must not require the specs-only decision to run"
            );
        }
    }

    // These follow a skipped producer. A status function that ignored the
    // skip would run them without their input and fail a specs-only change.
    let test = workflow(TEST_WORKFLOW);
    for (id, follows) in [
        (
            "test-windows-core-stability",
            "needs.test-windows-core-build.result == 'success'",
        ),
        (
            "test-windows-index-stability",
            "needs.test-windows-core-build.result == 'success'",
        ),
    ] {
        let condition = condition(job(&test, id));
        assert!(
            condition.contains(follows) && !condition.contains("always()"),
            "{TEST_WORKFLOW}: `{id}` must skip with its producer, got {condition:?}"
        );
    }

    // `coverage / Rust Coverage` is reported by a job of the called workflow.
    // Skipping the caller job would leave that context unreported, so the
    // caller stays unconditional and the called jobs skip under their names.
    let caller = workflow("coverage-ci.yml");
    let caller_job = job(&caller, "coverage");
    assert!(
        caller_job.get("if").is_none() && caller_job.get("needs").is_none(),
        "coverage-ci.yml: `coverage` itself must always run so its inner checks report"
    );
}

/// FR-021 / AC-023 (1): the job that checks spec files never reads the
/// decision.
#[test]
fn the_spec_checks_run_on_every_change() {
    let doc = workflow("lint.yml");
    let always = job(&doc, "lint");
    assert!(
        !condition(always).contains("specs_only"),
        "lint.yml: `lint` must not condition on the specs-only decision"
    );
    assert!(
        !needs(always).iter().any(|need| need == SPECS_GATE_JOB),
        "lint.yml: `lint` must not wait for `{SPECS_GATE_JOB}`"
    );
    let lint = job(&doc, "lint");
    let scripts = run_scripts(lint);
    for needle in [
        "scripts/validate-specs.mjs",
        "scripts/validate-specs.test.mjs",
        "scripts/spec-file.test.mjs",
        "scripts/spec-bindings.mjs",
        "scripts/spec-bindings.test.mjs",
    ] {
        assert!(
            scripts.contains(needle),
            "lint.yml: `lint` must run `{needle}`"
        );
    }
    // FR-027: the job checks behaviour and specs, not style.
    for style in ["cargo fmt", "cargo doc", "markdownlint"] {
        assert!(!scripts.contains(style), "lint.yml: `lint` runs `{style}`");
    }
    assert!(!lint["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .any(|step| step["uses"]
            .as_str()
            .unwrap_or_default()
            .contains("markdown")));
}

/// The whole decision, command for command. A pathspec on the diff, a dropped
/// parent-count guard or a second assignment to `files` would each call a
/// change with Rust code specs-only.
const SPECS_DECISION_COMMANDS: &[&str] = &[
    "files=\"\"",
    "if [ \"$(git rev-list --parents -n 1 HEAD | wc -w)\" -eq 3 ]; then",
    "files=$(git diff --name-only --no-renames 'HEAD^1' HEAD) || files=\"\"",
    "fi",
    "echo \"$files\"",
    "python3 scripts/ci_specs_only.py <<<\"$files\" | tee -a \"$GITHUB_OUTPUT\"",
];

/// The gate job's decision, command for command. A push lists everything
/// since the last pushed tree its workflow ran to completion, because a
/// pending push run can be replaced before it starts; the event's own range
/// would then call a replaced code push specs-only. Without such a tree
/// (`conservative=true`) or with a failed diff nothing is listed, which is
/// not specs-only. The pull request branch is `SPECS_DECISION_COMMANDS`.
const SPECS_GATE_COMMANDS: &[&str] = &[
    "files=\"\"",
    "if [ \"$GITHUB_EVENT_NAME\" = push ]; then",
    "range=$(python3 scripts/ci_push_range.py --runs-file \"$RUNNER_TEMP/ci-push-runs.json\" --head \"$PUSH_HEAD\" --event-base \"$PUSH_BASE\") || range=\"\"",
    "if grep -qx 'conservative=false' <<<\"$range\"; then",
    "files=$(git diff --name-only --no-renames \"$(sed -n 's/^base=//p' <<<\"$range\")\" \"$PUSH_HEAD\") || files=\"\"",
    "fi",
    "elif [ \"$(git rev-list --parents -n 1 HEAD | wc -w)\" -eq 3 ]; then",
    "files=$(git diff --name-only --no-renames 'HEAD^1' HEAD) || files=\"\"",
    "fi",
    "echo \"$files\"",
    "python3 scripts/ci_specs_only.py <<<\"$files\" | tee -a \"$GITHUB_OUTPUT\"",
];

/// The commands of a `run:` script, without comments and indentation.
fn script_commands(run: &str) -> Vec<&str> {
    run.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

/// Steps of `Clippy & Rustfmt` that need the Rust toolchain and read no spec
/// file, by `name`, or by `uses` prefix where the step has no name.
const SPECS_SKIPPED_LINT_STEPS: &[&str] = &[
    "Cache Linux GTK dependency packages",
    "Install tray + GTK dependencies (Linux)",
    "dtolnay/rust-toolchain@",
    "Swatinem/rust-cache@",
    "Install cargo-machete",
    "Check unused dependencies",
    "Run Clippy",
    "Compile coverage build stamp tests",
    "Check coverage build stamps",
    WINDOWS_CODE_STEP,
];

/// FR-021 / FR-022: `Clippy & Rustfmt` always runs, but on a specs-only pull
/// request its Rust steps have nothing to check (5 of the job's 6 minutes,
/// median of 12 on 2026-12-10). The job decides inside itself, so it never
/// queues behind a gate, and a decision that failed runs every step.
#[test]
fn a_specs_only_change_skips_only_the_rust_steps_of_the_lint_job() {
    let doc = workflow("lint.yml");
    let steps = job(&doc, "lint")
        .get("steps")
        .and_then(Value::as_sequence)
        .expect("lint steps");
    let text = |step: &Value, key: &str| {
        step.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };

    let checkout = &steps[0];
    assert!(
        text(checkout, "uses").starts_with("actions/checkout@")
            && checkout["with"]["fetch-depth"].as_u64() == Some(2),
        "lint.yml: `lint` must fetch the tested merge commit and its parents"
    );

    let decision = steps
        .iter()
        .find(|step| text(step, "id") == "specs")
        .expect("lint.yml: `lint` must decide in a step with id `specs`");
    assert_eq!(
        text(decision, "if"),
        format!("${{{{ {SPECS_TITLE_PREFILTER} }}}}"),
        "lint.yml: only a spec-titled pull request is classified"
    );
    assert_eq!(
        decision.get("continue-on-error").and_then(Value::as_bool),
        Some(true),
        "lint.yml: a failed decision must not fail the job; it leaves the output unset"
    );
    assert_eq!(
        script_commands(&text(decision, "run")),
        SPECS_DECISION_COMMANDS,
        "lint.yml: the in-job decision must be the reviewed script, command for command"
    );

    let skip = "${{ steps.specs.outputs.specs_only != 'true' }}";
    let mut skipped = Vec::new();
    for step in steps {
        if text(step, "id") == "specs" {
            continue;
        }
        let label = match text(step, "name") {
            name if name.is_empty() => text(step, "uses"),
            name => name,
        };
        let rust_only = SPECS_SKIPPED_LINT_STEPS
            .iter()
            .any(|needle| label.starts_with(needle));
        if rust_only {
            assert_eq!(
                text(step, "if"),
                skip,
                "lint.yml: `{label}` must run unless the decision is the literal `true`"
            );
            skipped.push(label);
        } else {
            assert!(
                step.get("if").is_none(),
                "lint.yml: `{label}` must run on every change"
            );
        }
    }
    assert_eq!(
        skipped.len(),
        SPECS_SKIPPED_LINT_STEPS.len(),
        "lint.yml: every listed Rust step must exist, found {skipped:?}"
    );
}

const WINDOWS_CODE_STEP: &str = "Check the Windows code with Clippy";

/// FR-029 / AC-032: a develop pull request lints the code only Windows
/// compiles, inside the required lint job. No other job repeats it.
#[test]
fn a_develop_pull_request_lints_the_windows_code_in_a_required_job() {
    let doc = workflow("lint.yml");
    let steps = job(&doc, "lint")["steps"].as_sequence().unwrap();
    let last = steps.last().expect("lint steps");
    assert_eq!(last["name"].as_str(), Some(WINDOWS_CODE_STEP));
    assert_eq!(
        last["run"].as_str(),
        Some("bash scripts/ci-clippy-windows.sh")
    );
    assert!(
        last.get("continue-on-error").is_none(),
        "a finding must hold the merge back"
    );

    assert!(jobs(&doc).get("lint-windows").is_none());
    let script = std::fs::read_to_string(repo_root().join("scripts/ci-clippy-windows.sh")).unwrap();
    assert!(script.contains(
        "cargo clippy --target \"$TARGET\" -p gwt -p gwt-core --all-targets --all-features -- -D warnings"
    ));
    assert!(script.contains("TARGET=x86_64-pc-windows-gnu"));
}

/// FR-020: one implementation decides, from the changed files, in every
/// workflow. Outside test.yml the gate job exists only for that decision.
#[test]
fn every_workflow_takes_the_specs_only_decision_from_one_script() {
    let test = workflow(TEST_WORKFLOW);
    let gate = job(&test, CHANGES_JOB);
    let output = gate
        .get("outputs")
        .and_then(|outputs| outputs.get("specs_only"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        output.contains("steps.classify.outputs.specs_only"),
        "{TEST_WORKFLOW}: `{CHANGES_JOB}` must expose `specs_only` from the classifier, got {output:?}"
    );
    assert!(
        run_scripts(gate).contains(SPECS_ONLY_SCRIPT),
        "{TEST_WORKFLOW}: the classifier must call `{SPECS_ONLY_SCRIPT}`"
    );

    for file in SPECS_GATE_PUSH_HISTORY {
        let doc = workflow(file);
        let gate = jobs(&doc)
            .get(SPECS_GATE_JOB)
            .unwrap_or_else(|| panic!("{file} must declare the `{SPECS_GATE_JOB}` job"));
        let condition = condition(gate);
        // build.yml has no job left to skip on a develop pull request.
        let admission = if *file == "build.yml" {
            format!("{NOT_A_DEVELOP_PULL_REQUEST} && ({SPECS_GATE_ADMISSION})")
        } else {
            SPECS_GATE_ADMISSION.to_string()
        };
        assert_eq!(
            condition,
            format!("${{{{ {admission} }}}}"),
            "{file}: `{SPECS_GATE_JOB}` must take a runner only for a develop push or a spec-titled pull request"
        );
        assert_eq!(
            gate.get("runs-on").and_then(Value::as_str),
            Some("ubuntu-slim"),
            "{file}: `{SPECS_GATE_JOB}` only lists files"
        );
        assert_eq!(
            gate["permissions"]["actions"].as_str(),
            Some("read"),
            "{file}: `{SPECS_GATE_JOB}` reads its workflow's run history"
        );
        assert_eq!(gate["permissions"]["contents"].as_str(), Some("read"));

        let steps = gate["steps"].as_sequence().expect("gate steps");
        let text = |step: &Value, key: &str| step[key].as_str().unwrap_or_default().to_string();
        assert_eq!(steps.len(), 3, "{file}: checkout, push history, decision");

        // `0` alone is false in an expression and would select the other arm.
        let checkout = &steps[0];
        assert!(text(checkout, "uses").starts_with("actions/checkout@"));
        assert_eq!(
            text(&checkout["with"], "fetch-depth"),
            "${{ github.event_name == 'push' && '0' || '2' }}",
            "{file}: a push needs the commits back to the last pushed tree that ran, a pull request the tested merge commit and its parents"
        );
        let sparse = text(&checkout["with"], "sparse-checkout");
        assert_eq!(
            sparse.lines().collect::<Vec<_>>(),
            [SPECS_ONLY_SCRIPT, "scripts/ci_push_range.py"],
            "{file}: `{SPECS_GATE_JOB}` checks out the two scripts it runs"
        );

        let history = &steps[1];
        assert_eq!(text(history, "if"), "github.event_name == 'push'");
        assert_eq!(
            history["continue-on-error"].as_bool(),
            Some(true),
            "{file}: an unreadable history must run everything, not fail the gate"
        );
        let history_run = text(history, "run");
        assert!(
            history_run.contains(&format!("actions/workflows/{file}/runs"))
                && history_run.contains("-f event=push")
                && history_run.contains("-f status=completed")
                && history_run.contains("> \"$RUNNER_TEMP/ci-push-runs.json\""),
            "{file}: the push decision must read the completed push runs of its own workflow, got {history_run:?}"
        );

        let decision = &steps[2];
        assert_eq!(text(decision, "id"), "classify");
        assert!(
            decision.get("if").is_none() && decision.get("continue-on-error").is_none(),
            "{file}: a decision that fails must fail the gate, which runs every job"
        );
        let env = serde_yaml::to_string(&decision["env"]).unwrap();
        assert!(env.contains("github.event.before") && env.contains("github.event.after"));
        assert_eq!(
            script_commands(&text(decision, "run")),
            SPECS_GATE_COMMANDS,
            "{file}: `{SPECS_GATE_JOB}` must decide with the reviewed script, command for command"
        );
        let output = gate
            .get("outputs")
            .and_then(|outputs| outputs.get("specs_only"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert!(
            output.contains("outputs.specs_only"),
            "{file}: `{SPECS_GATE_JOB}` must expose `specs_only`, got {output:?}"
        );
    }

    // Coverage has no push runs, so its gate decides for pull requests alone.
    let coverage = workflow("coverage.yml");
    let gate = job(&coverage, SPECS_GATE_JOB);
    assert_eq!(
        condition(gate),
        format!("${{{{ {SPECS_TITLE_PREFILTER} }}}}")
    );
    assert_eq!(gate["runs-on"].as_str(), Some("ubuntu-slim"));
    let steps = gate["steps"].as_sequence().unwrap();
    assert_eq!(steps.len(), 2, "coverage.yml: checkout, decision");
    assert_eq!(steps[0]["with"]["fetch-depth"].as_u64(), Some(2));
    assert!(steps[1].get("if").is_none() && steps[1].get("continue-on-error").is_none());
    assert_eq!(
        script_commands(steps[1]["run"].as_str().unwrap()),
        SPECS_DECISION_COMMANDS
    );
}

fn collect_specs_mentions(dir: &std::path::Path, root: &std::path::Path, found: &mut Vec<String>) {
    const SKIPPED_DIRS: &[&str] = &[
        "target",
        "node_modules",
        ".git",
        "dist",
        "test-results",
        "playwright-report",
    ];
    const EXTENSIONS: &[&str] = &[
        "rs", "py", "mjs", "cjs", "js", "ts", "sh", "ps1", "yml", "yaml", "toml",
    ];
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if !SKIPPED_DIRS.contains(&name.as_str()) {
                collect_specs_mentions(&path, root, found);
            }
            continue;
        }
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
        if !kind.is_file() || !EXTENSIONS.contains(&extension) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if text.contains("specs/") {
            let relative = path.strip_prefix(root).expect("path under the repo root");
            found.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// FR-022 / AC-023 (3): the skip is sound only while nothing built or tested
/// reads a spec file. A new mention of `specs/` in code, scripts or workflows
/// fails here until it is reviewed. This finds a reader that names the
/// directory; it cannot find one that walks every tracked file (the frontend
/// surface-naming test does, and excludes the directory by name).
#[test]
fn nothing_outside_the_reviewed_list_mentions_the_specs_directory() {
    let root = repo_root();
    let mut found = Vec::new();
    for top in ["crates", "scripts", "tests", ".github", ".husky", ".config"] {
        collect_specs_mentions(&root.join(top), &root, &mut found);
    }
    found.sort();
    let unreviewed: Vec<&String> = found
        .iter()
        .filter(|path| !SPECS_PATH_MENTIONS.contains(&path.as_str()))
        .collect();
    assert!(
        unreviewed.is_empty(),
        "these files mention `specs/` but are not in SPECS_PATH_MENTIONS. If one reads a spec \
         file, its job must keep running on specs-only changes: {unreviewed:?}"
    );
}

/// AC-023 (4): every protected context is the name of a job in a workflow
/// that a pull request to that branch starts, so a skipped one reports under
/// the name branch protection waits for. A name nobody reports holds back
/// every pull request to the branch, the release pull request included.
#[test]
fn every_protected_context_is_still_reported_by_a_job() {
    for (base, contexts) in [("develop", PROTECTED_CONTEXTS), ("main", MAIN_CONTEXTS)] {
        let mut names = Vec::new();
        for (file, doc) in workflows() {
            let starts = triggers(&doc).get("pull_request").is_some_and(|event| {
                let branches = event.get("branches").and_then(Value::as_sequence);
                event.get("paths").is_none()
                    && event.get("paths-ignore").is_none()
                    && branches.is_none_or(|names| names.iter().any(|b| b.as_str() == Some(base)))
            });
            if !starts {
                continue;
            }
            for (id, body) in jobs(&doc) {
                let id = id.as_str().expect("job ids are strings");
                let display = body.get("name").and_then(Value::as_str).unwrap_or(id);
                names.push(display.to_string());
                if file == "coverage-ci.yml" && body.get("uses").is_some() {
                    for (inner_id, inner) in jobs(&workflow("coverage.yml")) {
                        let inner_id = inner_id.as_str().expect("job ids are strings");
                        let inner = inner
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(inner_id);
                        names.push(format!("{display} / {inner}"));
                    }
                }
            }
        }
        let missing: Vec<&&str> = contexts
            .iter()
            .filter(|context| !names.iter().any(|name| name == **context))
            .collect();
        assert!(
            missing.is_empty(),
            "no job reports these required checks for a pull request to {base}: {missing:?}"
        );
    }
}

/// `required_status_checks.contexts` of main on 2026-12-30.
const MAIN_CONTEXTS: &[&str] = &[
    "Clippy & Rustfmt",
    "Test (Rust)",
    "Build",
    "check-source-branch",
    "Test (Python runner)",
    "Test (Rust, Windows)",
    "Cargo Deny (advisories + sources)",
    "Check (Windows)",
    "Check (macOS)",
    "Test (Windows agent launch)",
    "Test (Frontend + WebView E2E)",
];

/// Workflows that check nothing: they publish, prepare, warm a cache, tell
/// somebody, or run only when a person starts them.
const NOT_CHECKS: &[&str] = &[
    "auto-merge.yml",
    "cache-warm.yml",
    "coverage-cache.yml",
    "feedback-intake.yml",
    "official-installers.yml",
    "post-merge-ci.yml",
    "prepare-release.yml",
    "release.yml",
    "spec-version-notice.yml",
    "windows-diagnostic.yml",
];

/// Steps that may fail without failing their job, because the job then does
/// more work and not less, or only reports.
const MAY_FAIL: &[&str] = &[
    "Swatinem/rust-cache@v2",
    "Restore instrumented workspace",
    "Read this PR's Test run history",
    "Read the push run history of this workflow",
    "Classify specs-only change",
    "Reopen Issues closed by the release merge",
];

/// FR-030 / AC-033: a check that runs is a check that stops. Every job a pull
/// request runs is required, or a required job needs it; no check runs on a push or
/// a schedule; and no step of a check may fail in silence.
#[test]
fn every_check_that_runs_can_stop_a_change() {
    for (file, doc) in workflows() {
        for (id, body) in jobs(&doc) {
            for step in body["steps"].as_sequence().into_iter().flatten() {
                if step.get("continue-on-error").is_some() {
                    let labels = [step["name"].as_str(), step["uses"].as_str()];
                    assert!(
                        labels
                            .iter()
                            .flatten()
                            .any(|label| MAY_FAIL.contains(label)),
                        "{file}/{id:?}: {labels:?} may fail and nobody would know"
                    );
                }
            }
        }
        if NOT_CHECKS.contains(&file.as_str()) {
            continue;
        }
        assert!(
            triggers(&doc).get("schedule").is_none(),
            "{file}: a scheduled check stops nothing"
        );
        assert!(
            triggers(&doc).get("push").is_none(),
            "{file}: a check of a pushed tree stops only what release.yml publishes; call it there"
        );
        for (base, contexts) in [("develop", PROTECTED_CONTEXTS), ("main", MAIN_CONTEXTS)] {
            // coverage.yml runs where coverage-ci.yml calls it.
            let (trigger, prefix) = if file == "coverage.yml" {
                (workflow("coverage-ci.yml"), "coverage / ")
            } else {
                (doc.clone(), "")
            };
            // Without `branches` it runs for a pull request to any branch.
            let on_base = triggers(&trigger).get("pull_request").is_some_and(|event| {
                let branches = event.get("branches").and_then(Value::as_sequence);
                branches.is_none_or(|names| names.iter().any(|b| b.as_str() == Some(base)))
            });
            if !on_base || file == "coverage-ci.yml" {
                continue;
            }
            let runs = |body: &Value| {
                let condition = condition(body);
                !condition.contains(CANDIDATE_ONLY)
                    && !condition.contains("github.event_name == 'push' && failure()")
                    && !(base == "develop" && condition.contains(NOT_A_DEVELOP_PULL_REQUEST))
            };
            let mut stops: Vec<String> = Vec::new();
            for (id, body) in jobs(&doc) {
                let id = id.as_str().unwrap();
                let name = format!("{prefix}{}", body["name"].as_str().unwrap_or(id));
                if contexts.contains(&name.as_str()) {
                    stops.push(id.to_string());
                }
            }
            let mut next = 0;
            while next < stops.len() {
                for need in needs(job(&doc, &stops[next])) {
                    if !stops.contains(&need) {
                        stops.push(need);
                    }
                }
                next += 1;
            }
            for (id, body) in jobs(&doc) {
                let id = id.as_str().unwrap();
                assert!(
                    !runs(body) || stops.iter().any(|stop| stop == id),
                    "{file}/{id}: it runs for a pull request to {base} and cannot stop it"
                );
            }
        }
    }
}
