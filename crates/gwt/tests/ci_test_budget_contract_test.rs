//! Contract tests for the `Test (Rust)` wall-clock budget (Issue #4055).
//!
//! `cargo test --workspace --all-features` ran under `timeout-minutes: 15`
//! while the step itself measured 500–725s across 21 green runs and crossed
//! 900s on a slow runner (run 34063577896: compile ~3m, gwt lib 231s, gwt bin
//! 318s — 2.5x the usual 100s / 90s — then killed with every `test result:`
//! line `ok`). A green suite that dies on the step clock is a budget defect,
//! not a test failure, so the budget is pinned here: the step gets at least
//! +50% over the measured p95 (~11 min), and the job declares its own ceiling
//! that covers every step it runs.
//!
//! Issue #4134 extends the same subject from one step's ceiling to the
//! workflow's critical path. `test-windows-default-parallel` measured 2806s —
//! `test.yml`'s whole critical path — re-running on Windows a suite Linux had
//! already run, and the agent-launch matrix paid the same 279s cold build four
//! times to run 137s of tests. Those are composition defects, so the
//! composition is pinned here alongside the budgets.

use std::fs;
use std::path::PathBuf;

const TEST_WORKFLOW: &str = ".github/workflows/test.yml";

#[test]
fn linux_build_omits_line_tables_only_after_cache_restoration() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&read(".github/workflows/build.yml")).unwrap();
    assert!(workflow["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
    let jobs = workflow["jobs"].as_mapping().unwrap();
    for (name, job) in jobs {
        assert!(job["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
        let Some(steps) = job["steps"].as_sequence() else {
            continue;
        };
        for step in steps {
            if name == "build" && step["name"] == "Build workspace targets" {
                assert_eq!(step["env"]["CARGO_PROFILE_DEV_DEBUG"], "0");
                assert_eq!(step["run"], "cargo build -p gwt-core -p gwt --all-features");
                assert!(step["if"].is_null() && step["continue-on-error"].is_null());
            } else {
                assert!(step["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
            }
        }
    }
    let steps = workflow["jobs"]["build"]["steps"].as_sequence().unwrap();
    let cache = steps
        .iter()
        .position(|step| step["uses"] == "Swatinem/rust-cache@v2")
        .unwrap();
    let build = steps
        .iter()
        .position(|step| step["name"] == "Build workspace targets")
        .unwrap();
    assert!(cache < build);
    assert_eq!(steps[cache]["with"]["shared-key"], "linux-workspace");
}

#[test]
fn macos_socket_targets_compile_before_the_execution_budget() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&read(".github/workflows/build.yml")).unwrap();
    let steps = workflow["jobs"]["check-macos"]["steps"]
        .as_sequence()
        .unwrap();
    let execution = steps
        .iter()
        .position(|step| step["run"] == "bash scripts/test-short-socket-fixtures.sh")
        .unwrap();
    assert_eq!(steps[execution]["timeout-minutes"].as_u64(), Some(15));
    let preparation = steps[..execution]
        .iter()
        .find(|step| step["name"] == "Check macOS compilation")
        .unwrap();
    assert!(preparation["if"].is_null() && preparation["continue-on-error"].is_null());
    let commands = preparation["run"].as_str().unwrap();
    assert!(commands
        .lines()
        .any(|line| line.trim() == "cargo check -p gwt-core -p gwt"));
    assert!(commands.lines().any(|line| line.trim()
        == "CARGO_PROFILE_TEST_DEBUG=0 node scripts/ci-windows-tests.mjs build socket"));
    assert!(steps[..execution].iter().any(|step| {
        step["uses"]
            .as_str()
            .is_some_and(|uses| uses.starts_with("actions/setup-node@"))
            && step["with"]["node-version"] == "24"
    }));
    let script = read("scripts/test-short-socket-fixtures.sh");
    assert!(!script.lines().any(|line| line.starts_with("cargo ")));
    for command in [
        "gwt-core lib gwt_core test_support::tests::socket_",
        "gwt-core test test_hygiene_test socket_",
        "gwt-core test daemon_socket_path_limit",
        "gwt lib gwt daemon -- --test-threads=1",
        "gwt example socket_fixtures daemon_project_root_test -- --test-threads=1",
    ] {
        assert!(
            script
                .lines()
                .any(|line| line
                    == format!("node scripts/ci-windows-tests.mjs run-socket {command}")),
            "reuse the prepared artifact with the same socket filter and threading: {command}"
        );
    }
    let manifest = read("crates/gwt/Cargo.toml");
    let manifest: toml::Value = toml::from_str(&manifest).unwrap();
    let examples = manifest["example"].as_array().unwrap();
    for name in ["gwtd", "socket_fixtures"] {
        let example = examples
            .iter()
            .find(|example| example["name"].as_str() == Some(name))
            .unwrap();
        assert_eq!(example["test"].as_bool(), Some(false));
    }
    assert!(read("crates/gwt/examples/socket_fixtures.rs")
        .contains("../tests/daemon_project_root_test.rs"));
    assert_eq!(steps[execution]["env"]["CARGO_PROFILE_TEST_DEBUG"], "0");
    // Keep default builds and cache keys on the ordinary profile. Only these
    // test artifacts omit line tables, including when the script reuses them.
    assert!(workflow["jobs"]["check-macos"]["env"].is_null());
    for (index, step) in steps.iter().enumerate() {
        assert!(step["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
        if index != execution {
            assert!(step["env"]["CARGO_PROFILE_TEST_DEBUG"].is_null());
        }
    }
}

#[test]
fn real_model_step_only_runs_index_runner_ignored_tests() {
    let workflow = read(TEST_WORKFLOW);
    let steps = named_steps(&workflow);
    let (_, body) = steps
        .iter()
        .find(|(name, _)| name == "Run ignored e2e tests with real e5 model")
        .expect("real model step must exist");
    let command = body
        .lines()
        .find_map(|line| line.trim().strip_prefix("run: "))
        .expect("real model command must exist");
    assert_eq!(
        command, "cargo test -p gwt-core --test index_runner_spawn -- --ignored",
        "Do not run watcher_native or baseline regeneration in the model job"
    );
}

#[test]
fn python_runner_installs_cpu_torch_and_preserves_the_full_suite() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&read(TEST_WORKFLOW)).unwrap();
    let job = &workflow["jobs"]["test-python-runner"];
    let steps = job["steps"].as_sequence().unwrap();
    let install = steps
        .iter()
        .find(|step| step["name"] == "Install runtime deps")
        .unwrap();
    let commands = install["run"].as_str().unwrap();
    assert_eq!(install["id"], "runtime");
    let cpu = commands
        .find("pip install --no-cache-dir torch --index-url https://download.pytorch.org/whl/cpu")
        .expect("CPU-only Python CI must not download the CUDA stack");
    let runtime = commands
        .find(
            "pip install --no-cache-dir -r crates/gwt-core/runtime/project_index_requirements.txt",
        )
        .unwrap();
    assert!(cpu < runtime);
    assert!(commands.contains("pip install --no-cache-dir pytest"));
    assert!(commands.contains("pip check"));
    assert!(commands.contains("assert torch.version.cuda is None"));
    assert!(install["continue-on-error"].is_null());
    let tests = steps
        .iter()
        .find(|step| step["name"] == "Run Phase 8 runner tests")
        .unwrap();
    assert_eq!(
        tests["run"],
        "\"${{ steps.runtime.outputs.venv }}/bin/python\" -m pytest -q crates/gwt-core/runtime/tests crates/gwt-core/runtime/test_chroma_index_runner.py"
    );
    assert_eq!(tests["env"]["GWT_INDEX_FAKE_EMBEDDING"], "1");
    assert!(tests["continue-on-error"].is_null());
    assert!(tests["env"]["HOME"].is_null());
    assert!(tests["env"]["USERPROFILE"].is_null());
}

#[test]
fn real_model_bootstrap_installs_cpu_torch_before_runtime_dependencies() {
    let workflow = read(TEST_WORKFLOW);
    let steps = named_steps(&workflow);
    let (_, body) = steps
        .iter()
        .find(|(name, _)| name == "Install runtime deps")
        .expect("one shared runtime installation must exist");
    let cpu_install = body
        .find("pip install --no-cache-dir torch --index-url https://download.pytorch.org/whl/cpu")
        .expect("CPU runner must select CPU torch instead of downloading the CUDA stack");
    let runtime_install = body
        .find(
            "pip install --no-cache-dir -r crates/gwt-core/runtime/project_index_requirements.txt",
        )
        .expect("keep shared runtime requirements without caching disposable wheels");
    assert!(cpu_install < runtime_install);
    assert!(body.contains("pip check"));
    assert!(body.contains("echo \"venv=$venv\" >> \"$GITHUB_OUTPUT\""));

    // Cargo tests reject the runner's real HOME and resolve content-addressed assets.
    assert!(body.contains("mktemp -d /tmp/gwt-e5-home.XXXXXX"));
    assert!(body.contains("sha256sum crates/gwt-core/runtime/project_index_requirements.txt"));
    assert!(body.contains("cut -c1-16"));
    assert!(body.contains("venvs/chroma-venv-${requirements_hash}"));

    let workflow: serde_yaml::Value = serde_yaml::from_str(&workflow).unwrap();
    let job = &workflow["jobs"]["test-python-runner"];
    assert_eq!(job["name"], "Test (Python runner)");
    let steps = job["steps"].as_sequence().unwrap();
    let bootstrap = steps
        .iter()
        .find(|step| step["name"] == "Bootstrap gwt runtime assets")
        .unwrap();
    let body = bootstrap["run"].as_str().unwrap();
    assert!(body.contains("sha256sum crates/gwt-core/runtime/chroma_index_runner.py"));
    assert!(body.contains("runners/chroma_index_runner-${runner_hash}.py"));
    assert!(body.contains("cp crates/gwt-core/runtime/index_path_policy.json"));
    assert!(
        !body.contains("pip install"),
        "reuse the required suite's venv"
    );
    assert_eq!(
        bootstrap["env"]["RUNTIME_HOME"],
        "${{ steps.runtime.outputs.home }}"
    );
    let run = job["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| step["name"] == "Run ignored e2e tests with real e5 model")
        .unwrap();
    assert_eq!(run["timeout-minutes"].as_u64(), Some(30));
    // pr-ci-throughput FR-030: the real model is part of the required check.
    for name in [
        "Snapshot real HOME project stores",
        "Cache HuggingFace model (e5-base)",
        "Bootstrap gwt runtime assets",
        "Run ignored e2e tests with real e5 model",
    ] {
        let step = steps.iter().find(|step| step["name"] == name).unwrap();
        assert!(step.get("if").is_none(), "{name}");
        assert!(step.get("continue-on-error").is_none(), "{name}");
    }
    assert!(workflow["jobs"].get("test-index-e2e").is_none());
    for key in ["HOME", "USERPROFILE"] {
        assert_eq!(run["env"][key], "${{ steps.runtime.outputs.home }}");
    }
    assert_eq!(run["env"]["GWT_INDEX_FAKE_EMBEDDING"], "0");
    for key in ["CARGO_HOME", "RUSTUP_HOME", "HF_HOME"] {
        assert!(run["env"][key]
            .as_str()
            .is_some_and(|value| value.starts_with("${{ steps.runtime.outputs.")));
    }
}

const RUST_JOB: &str = "  test:\n";
const RUN_TESTS_STEP: &str = "Run tests";
const AGENT_LAUNCH_JOB: &str = "  test-windows-agent-launch-e2e:";
/// Measured p95 of the `Run tests` step (21 green develop-bound runs on
/// 2026-09-06) is ~660s; +50% rounds to 17 minutes, and the Issue asks for
/// a budget that also absorbs a 2.5x-slow runner, hence 25.
const MIN_RUN_TESTS_MINUTES: u64 = 25;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("gwt crate must be nested under crates/")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    let path = repo_root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// Issue #4135: consolidation must keep every original integration source.
#[test]
fn consolidated_gwt_suites_register_every_integration_source_once() {
    use std::collections::BTreeSet;

    let manifest: toml::Value =
        toml::from_str(&read("crates/gwt/Cargo.toml")).expect("Cargo manifest");
    assert_eq!(
        manifest["package"]
            .get("autotests")
            .and_then(toml::Value::as_bool),
        Some(false)
    );
    let targets = manifest["test"].as_array().expect("explicit test targets");
    assert_eq!(
        targets.len(),
        10,
        "keep link fan-out bounded to ten harnesses"
    );
    let modules = regex::Regex::new(r#"#\[path\s*=\s*"([^"\n]+)"\]\s*mod\s+\w+\s*;"#)
        .expect("source-module pattern");
    let root = repo_root().join("crates/gwt");
    let originals: BTreeSet<_> = fs::read_dir(root.join("tests"))
        .expect("integration sources")
        .map(|entry| entry.expect("source entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .map(|path| path.canonicalize().expect("original source"))
        .collect();
    let mut registered = BTreeSet::new();
    for target in targets {
        let source = root.join(target["path"].as_str().expect("test path"));
        let contents = fs::read_to_string(&source).expect("test harness source");
        let members = std::iter::once(source.clone()).chain(modules.captures_iter(&contents).map(
            |capture| {
                source
                    .parent()
                    .expect("harness directory")
                    .join(&capture[1])
            },
        ));
        for member in members {
            let member = member.canonicalize().expect("registered source must exist");
            if originals.contains(&member) {
                assert!(registered.insert(member), "source registered twice");
            }
        }
    }
    assert_eq!(
        registered, originals,
        "no original test source may disappear"
    );

    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&read(TEST_WORKFLOW)).expect("test workflow");
    let steps = workflow["jobs"]["source-sync"]["steps"]
        .as_sequence()
        .expect("classification steps");
    let classify = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("classify"))
        .expect("classification step");
    assert!(
        steps[..classify].iter().any(|step| step["uses"]
            .as_str()
            .is_some_and(|uses| uses.starts_with("actions/checkout@"))
            && step.get("if").is_none()),
        "the consolidated source mapper needs a checkout for pull requests and merge groups"
    );
}

/// Separate integration files now share a process and must share its env lock.
#[test]
fn consolidated_environment_helpers_use_the_shared_core_lock() {
    let accessor = regex::Regex::new(r"(?ms)^fn env_(?:test_)?lock\(\)[^{]*\{(.*?)^\}")
        .expect("environment helper pattern");
    for entry in fs::read_dir(repo_root().join("crates/gwt/tests")).expect("test sources") {
        let path = entry.expect("source entry").path();
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let source = fs::read_to_string(&path).expect("test source");
        for helper in accessor.captures_iter(&source) {
            assert!(
                helper[1].contains("gwt_core::test_support::env_lock()"),
                "{} retains a separate process-global environment lock",
                path.display()
            );
        }
    }
}

/// The `test:` job body: from its header up to the next top-level job.
/// A regression step needs its prebuilt binaries and nothing else, so one run
/// reports every failure instead of hiding the later ones behind the first.
const LIBRARY_STEP: &str = "Run the Windows launch, terminal and file tests";
const RUNTIME_STEP: &str = "Run the Windows start, restore, update and hook tests";
const OTHER_CRATES_STEP: &str =
    "Run the tests of the worktree, settings, skill, record and container crates";
/// Taking one of these away needs a reason in the spec, like adding one.
const LIBRARY_FILTERS: &str =
    "home_path:: agent_registry::outside_change:: cli::tray:: launch_runtime:: \
    launch_wizard:: managed_assets:: agent_maintenance:: agents_migration:: \
    pm_registry:: pm_conversation:: session_finalizer:: session_inventory:: \
    persistence:: notices:: account_homes:: account_switch:: project_runtime:: \
    project_work_events:: execution_environments:: environment_choice:: index_worker:: \
    pane_runtime:: gui_single_instance:: update_drain:: update_settings:: cli::update:: \
    cli::open:: preset:: window_state:: worktree:: branch_cleanup:: cli::worktree_gc:: \
    docker_launch:: process:: scheduler_worker:: machine_settings:: first_run_setup:: \
    setup_checks:: issue_cache:: daemon_runtime:: mobile_connection:: mobile_host:: \
    usage_collection::";
const RUNTIME_FILTERS: &str =
    "update_front_door app_runtime::settings_update:: app_runtime::launch \
    app_runtime::pty_io:: app_runtime::persist_dispatcher:: \
    app_runtime::terminal_convergence:: app_runtime::first_run_setup:: \
    app_runtime::execution_environments:: app_runtime::project_tabs:: \
    app_runtime::tests::agent_maintenance_tests:: \
    app_runtime::tests::terminal_lifecycle_tests:: \
    app_runtime::tests::restore_launch_tests:: \
    app_runtime::tests::project_navigation_tests:: \
    app_runtime::tests::workspace_watcher_tests::";
const AFTER_BUILD: &str = "${{ !cancelled() && steps.build.outcome == 'success' }}";

/// A module-wide filter must fail when tests disappear or are ignored, but a
/// new test must not hold back a release candidate.
fn assert_passed_floor(run: &str, log: &str, floor: u32) {
    let count = format!(
        r#"passed="$(sed -nE 's/^test result: ok\. ([0-9]+) passed; 0 failed; 0 ignored;.*/\1/p' "$RUNNER_TEMP/{log}")""#
    );
    let gate = format!(r#"[[ "${{passed:-0}}" -ge {floor} ]]"#);
    assert!(run.contains(&count), "{log}: {run}");
    assert_eq!(
        run.trim_end().lines().last().map(str::trim),
        Some(gate.as_str())
    );
}

fn rust_job(workflow: &str) -> &str {
    let start = workflow
        .find(RUST_JOB)
        .unwrap_or_else(|| panic!("{TEST_WORKFLOW} must define the `test` job"));
    let body = &workflow[start + RUST_JOB.len()..];
    let end = body.find("\n\n  ").map(|at| at + 1).unwrap_or(body.len());
    &body[..end]
}

fn named_steps(job: &str) -> Vec<(String, String)> {
    let mut steps = Vec::new();
    let mut rest = job;
    while let Some(at) = rest.find("\n      - name:") {
        rest = &rest[at + 1..];
        let line_end = rest.find('\n').unwrap_or(rest.len());
        let name = rest["      - name:".len()..line_end].trim().to_string();
        let body = rest[line_end..]
            .split("\n      - ")
            .next()
            .expect("split always yields a first segment")
            .to_string();
        steps.push((name, body));
    }
    steps
}

fn timeout_minutes(body: &str) -> Option<u64> {
    body.lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("timeout-minutes:"))
        .and_then(|value| value.trim().parse().ok())
}

/// Job-level keys sit at six spaces directly under `test:`; step keys are
/// nested under `steps:`, so only the prefix before `steps:` is inspected.
fn job_timeout_minutes(job: &str) -> Option<u64> {
    let header = job.split("    steps:").next().unwrap_or(job);
    timeout_minutes(header)
}

/// AC-1: the `Run tests` step budget clears the measured p95 by at least
/// 50%, so a slow runner or a cold cache cannot fail a green suite.
#[test]
fn run_tests_step_budget_clears_measured_p95_with_margin() {
    let workflow = read(TEST_WORKFLOW);
    let job = rust_job(&workflow);
    let (_, body) = named_steps(job)
        .into_iter()
        .find(|(name, _)| name == RUN_TESTS_STEP)
        .unwrap_or_else(|| {
            panic!("{TEST_WORKFLOW} `test` job must keep a `{RUN_TESTS_STEP}` step")
        });
    let minutes = timeout_minutes(&body)
        .unwrap_or_else(|| panic!("`{RUN_TESTS_STEP}` must declare timeout-minutes:\n{body}"));
    assert!(
        minutes >= MIN_RUN_TESTS_MINUTES,
        "`{RUN_TESTS_STEP}` timeout-minutes is {minutes}; the step measured \
         500–725s green and exceeded 900s on a slow runner, so it needs at \
         least {MIN_RUN_TESTS_MINUTES} minutes (Issue #4055)"
    );
}

/// AC-1: the job ceiling is explicit and covers every step budget it runs,
/// so the step budgets stay the operative limits instead of an implicit
/// 360-minute job default or a job cap tighter than its own steps.
#[test]
fn rust_job_ceiling_is_explicit_and_covers_its_step_budgets() {
    let workflow = read(TEST_WORKFLOW);
    let job = rust_job(&workflow);
    let job_minutes = job_timeout_minutes(job)
        .unwrap_or_else(|| panic!("`test` job must declare its own timeout-minutes:\n{job}"));
    let step_total: u64 = named_steps(job)
        .iter()
        .filter_map(|(_, body)| timeout_minutes(body))
        .sum();
    assert!(
        job_minutes >= step_total,
        "`test` job timeout-minutes {job_minutes} is below the sum of its \
         step budgets {step_total}; the job cap would preempt the step caps"
    );
}

/// The job body from its header up to the next top-level job.
fn job_body<'a>(workflow: &'a str, header: &str) -> &'a str {
    let start = workflow
        .find(header)
        .unwrap_or_else(|| panic!("workflow must define `{}`", header.trim()));
    let body = &workflow[start + header.len()..];
    let end = body.find("\n\n  ").map(|at| at + 1).unwrap_or(body.len());
    &body[..end]
}

/// Issue #4839: hosted runners use deterministic contracts, not host measurements.
#[test]
fn hosted_windows_startup_selects_only_the_native_command_contract() {
    let workflow = read(TEST_WORKFLOW);
    let job = job_body(&workflow, "  test-windows-rust:");
    let (_, step) = named_steps(job)
        .into_iter()
        .find(|(name, _)| name == "Check Windows startup tray readiness contract")
        .expect("Windows startup contract step");
    assert!(step.contains("run: node scripts/ci-windows-tests.mjs run-runtime gwt test startup_tray_performance startup_metric_and_native_command_contract -- --exact --test-threads=1 --nocapture"));
    assert_eq!(timeout_minutes(&step), Some(1));
    assert!(step.contains(&format!("if: {AFTER_BUILD}")));
    assert!(
        !step.contains("--ignored"),
        "the selected test is not ignored"
    );
    for host_only in [
        "startup_tray_under_large_stopped_session_load",
        "startup_update_resume_under_large_session_load",
    ] {
        assert!(
            !job.contains(host_only),
            "{host_only} is a dev-host measurement"
        );
    }
}

#[test]
fn startup_git_budget_is_required_on_linux_and_windows() {
    let workflow = read(TEST_WORKFLOW);
    assert!(rust_job(&workflow)
        .contains("run: cargo nextest run --workspace --all-features --test-threads=1"));
    let job = job_body(&workflow, "  test-windows-rust:");
    let (_, step) = named_steps(job)
        .into_iter()
        .find(|(name, _)| name == "Check startup update Git-spawn budget")
        .expect("Windows must run the existing 1500-session Git budget test");
    assert!(step.contains("run: node scripts/ci-windows-tests.mjs run-runtime gwt bin gwt app_runtime::tests::workspace_resume_tests::startup_restore_update_marker_1500_sessions_bounds_git_spawns -- --exact --test-threads=1"));
    assert!(!step.contains("continue-on-error:"));
    assert!(step.contains(&format!("if: {AFTER_BUILD}")));
}

/// Issue #5564: slices must stay independent and their union must remain required.
#[test]
fn workspace_shards_preserve_the_complete_serial_test_selection() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&read(TEST_WORKFLOW)).expect("test workflow");
    assert_eq!(
        workflow["jobs"]["test-rust-required"]["runs-on"].as_str(),
        Some("ubuntu-slim")
    );
    let job = &workflow["jobs"]["test"];
    assert_eq!(job["strategy"]["fail-fast"].as_bool(), Some(false));
    let shards: Vec<_> = job["strategy"]["matrix"]["shard"]
        .as_sequence()
        .unwrap()
        .iter()
        .map(|value| value.as_u64().unwrap())
        .collect();
    assert_eq!(shards, vec![1, 2, 3, 4, 5, 6]);
    assert!(job["concurrency"]["group"]
        .as_str()
        .unwrap()
        .contains("matrix.shard"));
    let steps = job["steps"].as_sequence().unwrap();
    let step = |name| {
        steps
            .iter()
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap()
    };
    // Keep every Cargo invocation on the same test profile without changing
    // rust-cache's environment-derived key or the other jobs' build profiles.
    assert!(workflow["env"]["CARGO_PROFILE_TEST_DEBUG"].is_null());
    assert!(job["env"]["CARGO_PROFILE_TEST_DEBUG"].is_null());
    let test_steps = [
        "Build workspace test binaries",
        "Inventory workspace tests",
        RUN_TESTS_STEP,
        "Run doctests",
        "Run real-binary front-door tests (Xvfb)",
    ];
    for step in steps {
        if test_steps.contains(&step["name"].as_str().unwrap_or_default()) {
            assert_eq!(step["env"]["CARGO_PROFILE_TEST_DEBUG"], "0");
        } else {
            assert!(step["env"]["CARGO_PROFILE_TEST_DEBUG"].is_null());
        }
    }
    assert!(step("Build workspace test binaries")["run"]
        .as_str()
        .unwrap()
        .contains("cargo nextest list --workspace --all-features --list-type binaries-only --message-format json > target/workspace-test-evidence/binaries.json"));
    let inventory = step("Inventory workspace tests");
    assert_eq!(inventory["run"].as_str(), Some(
        "cargo nextest list --profile ci --binaries-metadata target/workspace-test-evidence/binaries.json --message-format json > target/workspace-test-evidence/inventory.json"));
    assert_eq!(inventory["timeout-minutes"].as_u64(), Some(3));
    assert_eq!(step(RUN_TESTS_STEP)["run"].as_str(), Some(
        "cargo nextest run --workspace --all-features --test-threads=1 --profile ci --partition slice:${{ matrix.shard }}/6"));
    let config: toml::Value = toml::from_str(&read(".config/nextest.toml")).unwrap();
    assert_eq!(
        config["profile"]["ci"]["scripts"][0]["list-wrapper"].as_str(),
        Some("ci-list-deadline")
    );
    // Issue #7724: coverage enumerates the same binaries before any per-test timeout applies.
    let coverage = &config["profile"]["coverage"]["scripts"][0];
    assert_eq!(coverage["list-wrapper"].as_str(), Some("ci-list-deadline"));
    assert_eq!(
        coverage["platform"].as_str(),
        config["profile"]["ci"]["scripts"][0]["platform"].as_str()
    );
    let command = &config["scripts"]["wrapper"]["ci-list-deadline"]["command"]["command-line"];
    assert_eq!(command[0].as_str(), Some("scripts/ci_nextest_list.py"));
    assert_eq!(command[1].as_str(), Some("60"));
    let front_door = step("Run real-binary front-door tests (Xvfb)");
    assert_eq!(front_door["run"].as_str(), Some(
        "dbus-run-session -- xvfb-run -a cargo test --workspace --all-features --test stable_server_port --test project_restore_integration --test open_cli_integration -- --ignored --test-threads=1 --nocapture"));
    assert_eq!(front_door["timeout-minutes"].as_u64(), Some(10));
    for name in ["Run doctests", "Run real-binary front-door tests (Xvfb)"] {
        assert_eq!(step(name)["if"].as_str(), Some("matrix.shard == 1"));
    }
    let upload = step("Upload workspace test inventory and results");
    assert_eq!(upload["if"].as_str(), Some("${{ always() }}"));
    assert_eq!(upload["with"]["if-no-files-found"].as_str(), Some("error"));
    let raw = read(TEST_WORKFLOW);
    let required = job_body(&raw, "  test-rust-required:");
    assert!(required.contains("pattern: workspace-tests-*"));
    assert!(required
        .contains("python3 scripts/ci_workspace_tests.py target/workspace-shards --shards 6"));
    assert!(!required.contains("continue-on-error"));
}

/// Issue #5170: the live browser checks added eight minutes to workspace
/// shard 1 alone (p50 19.8 minutes against 11.2-12.7 for shards 2-6 over 15
/// code PRs on 2026-12-10), so `Test (Rust)` waited for one shard. They own
/// a job that `Test (Rust)` still requires.
const LIVE_JOB: &str = "test-linux-live";
const LIVE_STEPS: [&str; 6] = [
    "Build checkout binaries for the live Issues regression",
    "Install Chromium for the live Issues regression",
    "Verify Issues operator hold in both themes",
    "Gate in-budget perf routes in both themes",
    "Walk a task from the request to the report",
    "Retain Issues operator hold evidence",
];

#[test]
fn required_linux_live_job_runs_t94418_in_both_themes() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&read(TEST_WORKFLOW)).unwrap();
    let jobs = &workflow["jobs"];
    let live = &jobs[LIVE_JOB];
    let steps = live["steps"]
        .as_sequence()
        .expect("T94418 must run in a required Linux job");
    assert_eq!(live["name"], "Test (Linux live browser checks)");
    assert_eq!(live["needs"], "source-sync");
    assert_eq!(live["if"], jobs["test"]["if"]);
    assert_eq!(live["runs-on"], "ubuntu-latest");
    assert!(live["timeout-minutes"].as_u64().is_some());
    assert!(live["continue-on-error"].is_null());
    let shard_steps = jobs["test"]["steps"].as_sequence().unwrap();
    for name in LIVE_STEPS {
        assert!(
            shard_steps.iter().all(|step| step["name"] != name),
            "{name} must not lengthen a workspace shard"
        );
    }
    // Same shared dependency cache as the shards; cache-warm.yml populates it.
    assert!(steps.iter().any(|step| {
        step["uses"]
            .as_str()
            .is_some_and(|uses| uses.starts_with("Swatinem/rust-cache@"))
            && step["with"]["shared-key"] == "linux-workspace"
    }));
    let position = |name: &str| steps.iter().position(|step| step["name"] == name);
    let browser = position("Verify Issues operator hold in both themes")
        .expect("T94418 must run in the required Linux live job");
    let regression = &steps[browser];
    // cargo test arms test-gh-guard; this job never runs it, so the build
    // below produces the operational binaries the browser uses.
    for step in steps {
        let run = step["run"].as_str().unwrap_or_default();
        assert!(!run.contains("cargo test") && !run.contains("nextest"));
        assert!(step["if"]
            .as_str()
            .is_none_or(|cond| !cond.contains("matrix")));
    }
    let restore = position("Build checkout binaries for the live Issues regression")
        .expect("the browser needs the checkout binaries");
    assert!(restore < browser);
    assert!(steps[restore]["if"].is_null());
    assert_eq!(steps[restore]["env"]["CARGO_PROFILE_DEV_DEBUG"], "0");
    assert_eq!(
        steps[restore]["run"],
        "cargo build -p gwt --bin gwt --bin gwtd"
    );
    assert!(regression["if"].is_null());
    assert_eq!(regression["env"]["GWT_PLAYWRIGHT_QUEUE_LAUNCH"], "1");
    assert!(regression["continue-on-error"].is_null());
    assert_eq!(regression["timeout-minutes"].as_u64(), Some(10));
    let run = regression["run"].as_str().unwrap();
    for argument in [
        "dbus-run-session -- xvfb-run -a",
        "issue-queue-launch-live.spec.ts",
        "--grep 'T94418 operator hold survives ordinary exit until explicit requeue$'",
        "--project=chromium-dark --project=chromium-light",
        "--workers=1 --retries=0 --trace=on",
        "chromium_dark_passed: 1, chromium_light_passed: 1, failed: 0",
    ] {
        assert!(
            run.contains(argument),
            "missing T94418 requirement {argument}"
        );
    }
    // Issue #9937: the display is for gwt's own GTK loop; the browser is headless.
    assert!(!run.contains("--headed"));
    // Issue #7662: a Linux-only failure must leave its trace and backend logs.
    let retain = position("Retain Issues operator hold evidence")
        .expect("T94418 failures must retain trace and backend log evidence");
    assert!(browser < retain);
    assert_eq!(steps[retain]["if"], "${{ failure() }}");
    let paths = steps[retain]["with"]["path"].as_str().unwrap();
    assert!(paths.contains("crates/gwt/playwright/test-results/"));
    assert!(paths.contains("linux-operator-hold-headed.json"));
    let gate = &jobs["test-rust-required"];
    for job in ["test", LIVE_JOB] {
        assert!(gate["needs"]
            .as_sequence()
            .unwrap()
            .iter()
            .any(|need| need == job));
    }
    assert_eq!(
        gate["steps"][0]["env"]["LIVE_RESULT"],
        format!("${{{{ needs.{LIVE_JOB}.result }}}}")
    );
    assert!(gate["steps"][0]["run"]
        .as_str()
        .unwrap()
        .contains("test \"$LIVE_RESULT\" = success"));
    let report = jobs["report-post-merge-failure"]["needs"]
        .as_sequence()
        .unwrap();
    assert!(report.iter().any(|need| need == LIVE_JOB));
}

/// SPEC #3820 AC-4: the inventory routes inside their #3700 budget are gated
/// in a required Linux job, so a regression fails before develop.
#[test]
fn required_linux_live_job_gates_in_budget_perf_routes_in_both_themes() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&read(TEST_WORKFLOW)).unwrap();
    let steps = workflow["jobs"][LIVE_JOB]["steps"]
        .as_sequence()
        .expect("the route budget gate must run in a required Linux job");
    let position = |name: &str| steps.iter().position(|step| step["name"] == name);
    let gate = position("Gate in-budget perf routes in both themes")
        .expect("the route budget gate must run in the required Linux live job");
    let restore = position("Build checkout binaries for the live Issues regression").unwrap();
    let retain = position("Retain Issues operator hold evidence").unwrap();
    assert!(restore < gate && gate < retain);
    let step = &steps[gate];
    assert!(step["if"].is_null());
    assert_eq!(step["env"]["GWT_PLAYWRIGHT_ROUTE_BUDGET_GATE"], "1");
    assert!(step["continue-on-error"].is_null());
    assert_eq!(step["timeout-minutes"].as_u64(), Some(10));
    let run = step["run"].as_str().unwrap();
    for argument in [
        "dbus-run-session -- xvfb-run -a",
        "route-inventory-live.spec.ts",
        "--grep 'in-budget inventory routes stay inside their #3700 budgets$'",
        "--project=chromium-dark --project=chromium-light",
        "--workers=1",
        "--retries=0",
        "--trace=on",
        "chromium_dark_passed: 1, chromium_light_passed: 1, failed: 0",
    ] {
        assert!(
            run.contains(argument),
            "missing route budget gate requirement {argument}"
        );
    }
    assert!(!run.contains("--headed"));
    let paths = steps[retain]["with"]["path"].as_str().unwrap();
    assert!(paths.contains("linux-route-budget-headed.json"));
    let spec = read("crates/gwt/playwright/tests/route-inventory-live.spec.ts");
    assert!(spec.contains("in-budget inventory routes stay inside their #3700 budgets"));
    for target in [
        "route:project.open",
        "route:pane.create",
        "route:pane.close",
        "route:prompt.send",
        "gwtd:board.post",
    ] {
        assert!(spec.contains(target), "the gate must drive {target}");
    }
}

/// The parts between a request and its report each had tests, and a reviewed
/// pull request still waited for a merge that nobody made.
#[test]
fn required_linux_live_job_walks_a_task_from_the_request_to_the_report() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&read(TEST_WORKFLOW)).unwrap();
    let steps = workflow["jobs"][LIVE_JOB]["steps"].as_sequence().unwrap();
    let position = |name: &str| steps.iter().position(|step| step["name"] == name);
    let walk = position("Walk a task from the request to the report").unwrap();
    for build in [
        "Build checkout binaries for the live Issues regression",
        "Build the phone that a walk connects to gwt",
    ] {
        assert!(position(build).unwrap() < walk, "{build}");
    }
    let step = &steps[walk];
    assert!(step["if"].is_null() && step["continue-on-error"].is_null());
    assert_eq!(step["timeout-minutes"].as_u64(), Some(18));
    let file = "crates/gwt/tests/rehearsal/flows.test.mjs";
    assert_eq!(step["run"], format!("node --test {file}"));
    let flows = read(file);
    assert_eq!(flows.matches("  test(\"").count(), 18);
    // Three more are written once and walked for each row above them: 25 in all.
    assert_eq!(flows.matches("test(`").count(), 3);
    for row in [
        "    [\"the PC goes down\", ",
        "    [\"an update\", ",
        "[[\"short\", 1200], [\"long\", 120_000]]",
        "[[\"\", null], [\", and gwt is killed while it waits\", \"kill\"], [\", and the machine goes down while it waits\", \"powerCut\"]]",
    ] {
        assert_eq!(flows.matches(row).count(), 1, "{row}");
    }
    let (_, rows) = flows.split_once("goes] of [\n").unwrap();
    let (rows, _) = rows.split_once("\n  ]) test(`").unwrap();
    assert_eq!(rows.lines().count(), 2, "{rows}");
    for left_out in [".skip", ".only", "skip: true"] {
        assert!(!flows.contains(left_out), "{left_out}");
    }
}

/// Every test stood on screens that somebody had written by hand, and a new input
/// line of Codex kept short messages from its Project Manager.
#[test]
fn a_required_job_talks_to_the_real_tools() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&read(TEST_WORKFLOW)).unwrap();
    let (jobs, id) = (&workflow["jobs"], "test-linux-real-tools");
    let job = &jobs[id];
    assert_eq!(job["if"], jobs[LIVE_JOB]["if"]);
    assert!(job["continue-on-error"].is_null());
    let gate = &jobs["test-rust-required"];
    let needs = gate["needs"].as_sequence().unwrap();
    assert!(needs.iter().any(|need| need == id));
    let result = gate["steps"][0]["run"].as_str().unwrap();
    assert!(result.contains("test \"$REAL_TOOLS_RESULT\" = success"));
    // Whatever a new version of a tool does, it can write nothing.
    let rights = job["permissions"].as_mapping().unwrap();
    assert!(rights.len() == 1 && job["permissions"]["contents"] == "read");
    let steps = job["steps"].as_sequence().unwrap();
    assert_eq!(steps[0]["with"]["persist-credentials"], false);
    let position = |name: &str| steps.iter().position(|step| step["name"] == name).unwrap();
    let file = "crates/gwt/tests/rehearsal/real-tools.test.mjs";
    let mut before = position("Build the checkout binaries");
    for (tools, install) in [("pinned", "npm ci "), ("newest", "npm install --no-save ")] {
        let [installed, walk] = [
            position(&format!("Install the {tools} tools")),
            position(&format!(
                "Talk to the Project Manager with the {tools} tools"
            )),
        ];
        assert!(before < installed && installed < walk);
        before = walk;
        let run = steps[installed]["run"].as_str().unwrap();
        assert!(run.starts_with(install), "{run}");
        let step = &steps[walk];
        assert!(step["if"].is_null() && step["continue-on-error"].is_null());
        assert_eq!(step["run"], format!("node --test {file}"));
        // Without them the walk is left out, and passes.
        for tool in ["GWT_REAL_CLAUDE", "GWT_REAL_CODEX"] {
            assert!(step["env"][tool]
                .as_str()
                .unwrap()
                .contains("looks/node_modules/.bin/"));
        }
    }
}

/// SPEC #3820 AC-4: the real-model search route (inventory P08) is held to its
/// #3700 budget before a release candidate, in the required Python job. It
/// compiles `gwt`, so only a develop pull request leaves it out.
#[test]
fn the_required_python_job_gates_the_real_model_search_route_budget() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&read(TEST_WORKFLOW)).unwrap();
    let steps = workflow["jobs"]["test-python-runner"]["steps"]
        .as_sequence()
        .unwrap();
    let position = |name: &str| {
        steps
            .iter()
            .position(|step| step["name"] == name)
            .unwrap_or_else(|| panic!("missing step: {name}"))
    };
    let model = position("Run ignored e2e tests with real e5 model");
    let build = position("Build the search route budget test");
    let gate = position("Gate the search route budget with real E5");
    assert!(model < build && build < gate);
    for step in [&steps[build], &steps[gate]] {
        assert_eq!(step["if"], "github.base_ref != 'develop'");
        assert!(step.get("continue-on-error").is_none());
        assert_eq!(step["env"]["CARGO_PROFILE_DEV_DEBUG"], "0");
    }
    assert_eq!(
        steps[build]["run"],
        "cargo test -p gwt --test runtime_tests --no-run"
    );
    let test = "real_e5_search_route_stays_within_its_budget";
    // `--exact` on a name that no longer exists runs nothing and passes.
    assert!(
        read("crates/gwt/tests/index_resource_harness_test.rs").contains(&format!("fn {test}()"))
    );
    assert_eq!(
        steps[gate]["run"].as_str().unwrap(),
        format!("cargo test -p gwt --test runtime_tests index_resource_harness_test::{test} -- --exact --ignored --test-threads=1 --nocapture")
    );
    // The test finds the index venv under this HOME.
    for (key, value) in steps[model]["env"].as_mapping().unwrap() {
        assert_eq!(&steps[gate]["env"][key], value, "{key:?}");
    }
}

/// pr-ci-throughput FR-032 / AC-035: what a Windows installation starts,
/// updates and replaces on disk stands before a candidate is published.
#[test]
fn the_required_windows_check_starts_updates_and_replaces_files() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&read(TEST_WORKFLOW)).unwrap();
    let required = &workflow["jobs"]["test-windows-required"];
    for (job, step, (filters_of, expected), crates) in [
        (
            "test-windows-rust-lib",
            LIBRARY_STEP,
            ("gwt lib gwt ", LIBRARY_FILTERS),
            &["gwt-agent lib", "gwt-terminal lib"][..],
        ),
        (
            "test-windows-rust-lib",
            OTHER_CRATES_STEP,
            ("", ""),
            &[
                "gwt-git",
                "gwt-config",
                "gwt-skills",
                "gwt-records",
                "gwt-docker",
                "gwt-github",
            ][..],
        ),
        (
            "test-windows-rust",
            RUNTIME_STEP,
            ("gwt bin gwt ", RUNTIME_FILTERS),
            &["gwt test hook_contracts"][..],
        ),
    ] {
        assert!(required["needs"]
            .as_sequence()
            .unwrap()
            .iter()
            .any(|need| need == job));
        let step = workflow["jobs"][job]["steps"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == step)
            .unwrap_or_else(|| panic!("{job}: missing `{step}`"));
        assert_eq!(step["if"].as_str(), Some(AFTER_BUILD));
        assert!(step.get("continue-on-error").is_none());
        let run = step["run"].as_str().unwrap();
        for name in crates {
            assert!(run.contains(name), "{job}: {name}");
        }
        if filters_of.is_empty() {
            continue;
        }
        // A filter that names nothing runs nothing and passes.
        let filters = run
            .split_once(filters_of)
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap();
        assert_eq!(filters, expected, "{job}: a filter came or went");
        for filter in filters.split_whitespace() {
            let module = filter.trim_end_matches("::").replace("::", "/");
            let src = repo_root().join("crates/gwt/src").join(&module);
            assert!(
                src.with_extension("rs").is_file() || src.join("mod.rs").is_file(),
                "{job}: no module `{filter}`"
            );
        }
    }
}

/// Issue #5437: Windows must exercise the real model across every search scope,
/// in the required check of the release candidate (pr-ci-throughput FR-031).
#[test]
fn the_required_windows_check_runs_the_real_index_scopes_and_background_contention() {
    let workflow = read(TEST_WORKFLOW);
    let job = job_body(&workflow, "  test-windows-index-e2e:");
    assert!(job.contains("runs-on: windows-latest"));
    assert_eq!(
        job.matches("continue-on-error:").count(),
        1,
        "only the compiler cache may fail"
    );
    assert_eq!(job.matches(" if: ").count(), 1, "no step may be skipped");
    let build = job
        .find("cargo test -p gwt --test runtime_tests --no-run")
        .expect("compile the runtime harness before either measurement");
    for test in [
        "index_resource_harness_test::real_e5_all_scopes_build_and_search",
        "index_resource_harness_test::real_warm_search_finishes_during_background_build_and_build_resumes",
    ] {
        let command = format!(
            "cargo test -p gwt --test runtime_tests {test} -- --exact --ignored --test-threads=1 --nocapture"
        );
        let run = job.find(&command).unwrap_or_else(|| panic!("missing {test}"));
        assert!(build < run, "compile before running {test}");
    }
}

#[test]
fn linux_infrastructure_regressions_run_beside_the_workspace_suite() {
    let workflow = read(TEST_WORKFLOW);
    let job = job_body(&workflow, "  test-linux-infrastructure:");
    let yaml: serde_yaml::Value = serde_yaml::from_str(&workflow).unwrap();
    let infrastructure = &yaml["jobs"]["test-linux-infrastructure"];
    assert!(infrastructure["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
    for step in infrastructure["steps"].as_sequence().unwrap() {
        let compiles = matches!(
            step["name"].as_str(),
            Some(
                "Build infrastructure regression artifacts"
                    | "Run gwtd verification artifact regression"
                    | "Run managed asset lock concurrency regression"
            )
        );
        if compiles {
            assert_eq!(step["env"]["CARGO_PROFILE_DEV_DEBUG"].as_str(), Some("0"));
        } else {
            assert!(step["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
        }
    }
    assert!(job.contains("runs-on: ubuntu-latest"));
    assert!(job.contains("shared-key: linux-workspace"));
    assert!(job.contains("cargo-nextest@"));
    assert!(job.contains("scripts/ci-apt.sh gtk-deps"));
    assert!(job.contains("needs: source-sync"));
    assert!(job.contains(
        "if: ${{ !cancelled() && github.base_ref != 'develop' && needs.source-sync.outputs.specs_only != 'true' }}"
    ));
    let prepare = job
        .find("cargo test -p gwt --all-features --lib --test cli_contracts --no-run")
        .expect("a fresh job must build the guarded gwtd and stress harness");
    assert!(
        prepare
            < job
                .find("scripts/test-gwtd-verification-artifact.py")
                .unwrap()
    );
    for script in [
        "scripts/test-nextest-timeout.mjs",
        "scripts/test-gwtd-verification-artifact.py",
        "scripts/test-managed-assets-lock-stress.py",
    ] {
        assert!(job.contains(script), "parallel job must retain {script}");
        assert!(
            !rust_job(&workflow).contains(script),
            "main job still runs {script}"
        );
    }
    // Exercise the actual shell: neither concurrent result may be lost.
    #[cfg(unix)]
    {
        let yaml: serde_yaml::Value = serde_yaml::from_str(&workflow).unwrap();
        let step = yaml["jobs"]["test-linux-infrastructure"]["steps"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|step| step["name"] == "Build infrastructure regression artifacts")
            .unwrap();
        assert_eq!(step["timeout-minutes"].as_u64(), Some(25));
        let probe = r#"
mkfifo "$PROBE_DIR/ready"
exec 3<>"$PROBE_DIR/ready"
cargo() {
    read -r -t 5 -u 3 || return 97
    touch "$PROBE_DIR/build-finished"
    return "$BUILD_EXIT"
}
node() {
    test "$*" = scripts/test-nextest-timeout.mjs || return 98
    printf 'ready\n' >&3
    return "$TIMEOUT_EXIT"
}
"#;
        for (build_exit, timeout_exit, expected) in [(0, 0, 0), (17, 0, 17), (0, 19, 19)] {
            let dir = tempfile::tempdir().unwrap();
            let result = gwt_core::process::resolved_command(
                gwt_core::process::ProcessPlanRequest::new("bash"),
            )
            .unwrap()
            .args(["-e", "-o", "pipefail", "-c"])
            .arg(format!("{probe}\n{}", step["run"].as_str().unwrap()))
            .env("PROBE_DIR", dir.path())
            .env("BUILD_EXIT", build_exit.to_string())
            .env("TIMEOUT_EXIT", timeout_exit.to_string())
            .output()
            .unwrap();
            assert_eq!(result.status.code(), Some(expected), "{result:?}");
            assert!(dir.path().join("build-finished").exists());
        }
    }
    let required = job_body(&workflow, "  test-rust-required:");
    assert!(required.contains("name: Test (Rust)\n"));
    assert!(
        required.contains("needs: [test, test-linux-infrastructure, test-linux-live, test-linux-live-gwt, test-linux-real-tools, source-sync]")
    );
    assert!(required.contains(
        "if: ${{ !cancelled() && github.base_ref != 'develop' && needs.source-sync.outputs.specs_only != 'true' }}"
    ));
    assert!(required.contains("RUST_RESULT: ${{ needs.test.result }}"));
    assert!(required.contains("INFRA_RESULT: ${{ needs.test-linux-infrastructure.result }}"));
    assert!(required.contains("test \"$RUST_RESULT\" = success"));
    assert!(required.contains("test \"$INFRA_RESULT\" = success"));
}

#[test]
fn windows_regression_slices_build_each_harness_once_and_gate_all_filters() {
    use serde_yaml::Value;

    let workflow = read(TEST_WORKFLOW);
    let warm = job_body(&workflow, "  test-windows-warm:");
    assert!(!workflow.contains("test-windows-regression-build:"));
    assert_eq!(
        workflow.matches("ci-windows-tests.mjs build warm").count(),
        1
    );
    assert_eq!(warm.matches("ci-windows-tests.mjs build warm").count(), 1);
    assert!(warm.contains("needs: source-sync"));
    assert!(
        warm.find("ci-windows-tests.mjs build warm").unwrap()
            < warm.find("ci-windows-tests.mjs run-warm").unwrap()
    );
    assert!(warm.contains("ci-windows-tests.mjs run-warm gwt lib gwt cli::hook::event_dispatcher::tests::warm_four_megabyte_history_user_prompt_submit_p95_stays_within_budget -- --exact --test-threads=1"));

    let doc: Value = serde_yaml::from_str(&workflow).expect("Test workflow");
    let warm_job = &doc["jobs"]["test-windows-warm"];
    assert!(warm_job["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
    for step in warm_job["steps"].as_sequence().unwrap() {
        if step["run"].as_str() == Some("node scripts/ci-windows-tests.mjs build warm") {
            assert_eq!(step["env"]["CARGO_PROFILE_DEV_DEBUG"].as_str(), Some("0"));
        } else {
            assert!(step["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
        }
    }
    let invocation =
        regex::Regex::new(r"node scripts/ci-windows-tests\.mjs (run(?:-lib|-runtime)?) ([^\r\n]+)")
            .expect("default regression invocation");
    let mut actual_filters = Vec::new();
    for (name, group, command, lib) in [
        ("test-windows-rust", "default-runtime", "run-runtime", false),
        ("test-windows-rust-lib", "default-lib", "run-lib", true),
    ] {
        let job = &doc["jobs"][name];
        assert_eq!(
            job["needs"].as_str(),
            Some("source-sync"),
            "{name} must start independently"
        );
        assert!(job["strategy"].is_null(), "{name} builds each harness once");
        assert!(job["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
        let steps = job["steps"].as_sequence().expect("regression steps");
        assert_eq!(
            steps[0]["with"]["ref"].as_str(),
            Some("${{ github.event.pull_request.head.sha || github.sha }}"),
            "T453 native evidence must use the exact PR head"
        );
        let build_command = format!("node scripts/ci-windows-tests.mjs build {group}");
        assert_eq!(workflow.matches(&build_command).count(), 1);
        let build = steps
            .iter()
            .position(|step| step["run"].as_str() == Some(build_command.as_str()))
            .expect("each regression group needs its own build");
        assert_eq!(
            steps[build]["env"]["CARGO_PROFILE_DEV_DEBUG"].as_str(),
            Some("0")
        );
        assert!(steps[build]["if"].is_null());
        assert_eq!(steps[build]["id"].as_str(), Some("build"));
        // Issue #1921 T453: exact acceptance precedes each slice's broader
        // regressions and cannot pass with a renamed or ignored test.
        let exact = &steps[build + 1];
        assert!(exact["name"]
            .as_str()
            .unwrap()
            .starts_with("Run T453 exact Windows"));
        assert_eq!(exact["shell"].as_str(), Some("bash"));
        assert_eq!(exact["if"].as_str(), Some(AFTER_BUILD));
        assert!(exact["continue-on-error"].is_null());
        let exact_run = exact["run"].as_str().unwrap();
        assert!(exact_run.contains("\"$@\" | tee \"$RUNNER_TEMP/t453-exact.log\""));
        assert!(exact_run.contains("grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;'"));
        if !lib {
            for suffix in ["to_explicit_hook_binary_pin", "without_a_runtime_guard"] {
                assert!(exact_run.contains(&format!("exact node scripts/ci-windows-tests.mjs run-runtime gwt bin gwt app_runtime::tests::continuation_completion_tests::agent_use_converges_legacy_config_{suffix} -- --exact --test-threads=1 --nocapture")));
            }
        }
        let expected_exact_cases = if lib { 7 } else { 10 };
        assert_eq!(
            exact_run
                .matches("exact node scripts/ci-windows-tests.mjs")
                .count(),
            expected_exact_cases
        );
        assert_eq!(
            exact_run
                .matches(" -- --exact --test-threads=1 --nocapture")
                .count(),
            expected_exact_cases
        );
        if lib {
            let feedback = &steps[build + 2];
            assert_eq!(
                feedback["name"].as_str(),
                Some("Run Windows feedback ownership and bootstrap contracts"),
                "the exact-head library slice must execute the new feedback tests"
            );
            assert_eq!(feedback["shell"].as_str(), Some("bash"));
            assert_eq!(feedback["if"].as_str(), Some(AFTER_BUILD));
            assert!(feedback["continue-on-error"].is_null());
            let feedback_run = feedback["run"].as_str().unwrap();
            assert!(feedback_run.contains("node scripts/ci-windows-tests.mjs run-lib gwt lib gwt cli::feedback -- --test-threads=1 --nocapture | tee \"$RUNNER_TEMP/feedback-ownership.log\""));
            assert_passed_floor(feedback_run, "feedback-ownership.log", 43);
            assert_eq!(
                steps[build + 3]["name"].as_str(),
                Some("Run native fleet orphan process handle contracts"),
                "feedback must run after T453 exact cases and before fleet regressions"
            );
            let fleet = steps
                .iter()
                .find(|step| {
                    step["name"].as_str()
                        == Some("Run native fleet orphan process handle contracts")
                })
                .expect("Windows must execute both fleet process handle contracts");
            assert!(
                fleet["run"]
                    .as_str()
                    .unwrap()
                    .contains("grep -Fq 'test result: ok. 2 passed; 0 failed; 0 ignored;'"),
                "the native handle filter must not pass with zero matches"
            );
            let issuer = &steps[build + 4];
            assert_eq!(
                issuer["name"].as_str(),
                Some("Run Windows diagnostic issuer contracts")
            );
            assert_eq!(issuer["shell"].as_str(), Some("bash"));
            assert_eq!(issuer["timeout-minutes"].as_u64(), Some(5));
            assert_eq!(issuer["if"].as_str(), Some(AFTER_BUILD));
            assert!(issuer["continue-on-error"].is_null());
            let issuer_run = issuer["run"].as_str().unwrap();
            assert!(issuer_run.contains("node scripts/ci-windows-tests.mjs run-lib gwt lib gwt cli::actions::diagnostic::tests:: -- --test-threads=1 --nocapture | tee \"$RUNNER_TEMP/diagnostic-issuer.log\""));
            assert_passed_floor(issuer_run, "diagnostic-issuer.log", 7);
        }
        for (index, step) in steps.iter().enumerate() {
            if step["uses"].as_str() == Some("Swatinem/rust-cache@v2") {
                assert!(step["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
            }
            let Some(run) = step["run"].as_str() else {
                continue;
            };
            // The other crates have no filters: each is built and run once.
            assert_eq!(
                run.contains("cargo test"),
                step["name"] == OTHER_CRATES_STEP,
                "filters execute prebuilt binaries"
            );
            for capture in invocation.captures_iter(run) {
                assert!(build < index, "{name} must build before running filters");
                if step["name"] == "Repeat pending-endpoint Quit regression on Windows" {
                    assert!(lib);
                    assert_eq!(
                        step["if"],
                        "${{ !cancelled() && steps.build.outcome == 'success' && needs.source-sync.outputs.quit_subscriber_changed != 'false' }}"
                    );
                    assert!(step["continue-on-error"].is_null());
                    assert_eq!(step["shell"], "bash");
                    assert!(run.contains("for (( run = 1; run <= 50; run++ )); do"));
                    assert!(
                        run.contains("grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;'")
                    );
                } else {
                    assert_eq!(
                        step["if"].as_str(),
                        Some(AFTER_BUILD),
                        "every default regression filter runs, whatever failed before it"
                    );
                }
                assert_eq!(&capture[1], command);
                let filter = &capture[2];
                assert_eq!(filter.split_whitespace().nth(1) == Some("lib"), lib);
                // `the_required_windows_check_starts_updates_and_replaces_files`
                // looks at these two steps.
                if step["name"] != LIBRARY_STEP && step["name"] != RUNTIME_STEP {
                    actual_filters.push(filter.to_owned());
                }
            }
        }
    }

    let required = &doc["jobs"]["test-windows-required"];
    let needs = required["needs"]
        .as_sequence()
        .expect("protected Windows dependencies");
    let gate = required["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| step["env"]["WINDOWS_RESULT"].as_str().is_some())
        .expect("protected Windows result gate");
    let gate_run = gate["run"].as_str().unwrap();
    for name in ["test-windows-rust", "test-windows-rust-lib"] {
        assert!(needs.iter().any(|need| need.as_str() == Some(name)));
        let result = format!("${{{{ needs.{name}.result }}}}");
        let key = gate["env"]
            .as_mapping()
            .unwrap()
            .iter()
            .find_map(|(key, value)| {
                (value.as_str() == Some(result.as_str())).then(|| key.as_str().unwrap())
            })
            .expect("both regression results must reach the protected gate");
        assert!(gate_run.contains(&format!("test \"${key}\" = success")));
    }

    let runtime = &doc["jobs"]["test-windows-rust"];
    let driver = runtime["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("verification_driver_cli_test::"))
        })
        .expect("five workers must retain all ten real-artifact repetitions");
    assert_eq!(driver["if"].as_str(), Some(AFTER_BUILD));
    assert!(driver["continue-on-error"].is_null());
    assert_eq!(driver["timeout-minutes"].as_u64(), Some(20));
    let driver_run = driver["run"].as_str().unwrap();
    let probe_command = "python crates/gwt-core/tests/fixtures/run_windows_cmd_runner_probe.py";
    assert_eq!(workflow.matches(probe_command).count(), 1);
    let probe = driver_run
        .find(probe_command)
        .expect("the independent cmd probe must run alongside the driver workers");
    assert!(driver_run[..probe].contains("Start-Job"));
    assert!(driver_run[..probe].contains("$env:CARGO_PROFILE_DEV_DEBUG = '0'"));
    assert!(driver_run[probe..].contains("if ($LASTEXITCODE -ne 0)"));
    let runtime_steps = runtime["steps"].as_sequence().unwrap();
    let joined = runtime_steps
        .iter()
        .position(|step| step == driver)
        .unwrap();
    let provenance = &runtime_steps[joined + 1];
    assert_eq!(provenance["uses"], "actions/upload-artifact@v7");
    assert_eq!(provenance["if"], "${{ !cancelled() }}");
    assert_eq!(
        provenance["with"]["name"],
        "windows-cmd-consumer-provenance"
    );
    assert_eq!(
        provenance["with"]["path"],
        "target/issue6474-probe/green.json"
    );
    assert_eq!(provenance["with"]["if-no-files-found"], "error");
    assert!(driver_run.contains("1..5 | ForEach-Object"));
    assert!(driver_run.contains("Start-Job"));
    assert!(driver_run.contains("$attempt -le 2"));
    assert!(driver_run.contains("verification_driver_cli_test:: -- --test-threads=1"));
    assert_eq!(
        driver_run.matches("verification_driver_cli_test::").count(),
        1
    );
    assert!(!driver_run.contains("cli::verification_record::driver::"));
    assert!(
        driver_run.contains("throw"),
        "native command failures must fail their worker"
    );
    assert!(driver_run.contains("Wait-Job") && driver_run.contains("Receive-Job"));
    assert!(
        driver_run.contains(".State -ne 'Completed'")
            || driver_run.contains("Where-Object State -ne Completed")
    );
    assert!(
        driver_run.contains("exit 1"),
        "any failed worker must fail the required job"
    );

    // Issue #5565 split the original 49 default filters across both hosts.
    // Issue #5560 adds the FIFO regression; warm keeps its separate filter above.
    let mut expected_filters = vec![
        "gwt lib gwt cli::feedback -- --test-threads=1 --nocapture | tee \"$RUNNER_TEMP/feedback-ownership.log\"",
        "gwt lib gwt cli::fleet_disposition::tests::orphan_process_handle_ -- --test-threads=1 --nocapture",
        "gwt lib gwt cli::actions::diagnostic::tests:: -- --test-threads=1 --nocapture | tee \"$RUNNER_TEMP/diagnostic-issuer.log\"",
        "gwt test runtime_tests mobile_link_test:: -- --test-threads=1",
        "gwt lib gwt mobile_coordinator::storage::windows_tests:: -- --nocapture | tee \"$RUNNER_TEMP/phone-storage.log\"",
        "gwt lib gwt mobile_input_permit:: -- --nocapture | tee \"$RUNNER_TEMP/phone-permit.log\"",
        "gwt lib gwt issue_cache::tests::targeted_issue_refresh_writes_one_snapshot_without_marking_full_cache_fresh -- --exact",
        "gwt bin gwt app_runtime::tests::continuation_completion_tests::agent_use_converges_legacy_config_without_a_runtime_guard -- --exact --test-threads=1 --nocapture",
        "gwt test hook_contracts hook_health_test::codex_repair_migrates_only_the_legacy_dispatcher_in_a_shared_event -- --exact --test-threads=1 --nocapture",
        "gwt test hook_contracts hook_health_test::codex_hook_audit_and_repair_cover_worktree_local_and_workspace_home_copies -- --exact --test-threads=1",
        "gwt bin gwt dispatch_watchdog::tests:: -- --test-threads=1",
        "gwt bin gwt attachment -- --test-threads=1",
        "gwt-core test process_priority_roundtrip -- --nocapture",
        "gwt-core test windows_process_resolver",
        "gwt-core test process_adapter_parity",
        "gwt-core test windows_claude_user_agent",
        "gwt-agent lib gwt_agent real_bun_global_placeholder_fixture",
        "gwt-agent lib gwt_agent direct_runner_resolution_failure_still_emits_an_end_summary",
        "gwt bin gwt real_bun_global_placeholder_fixture",
        "gwt bin gwt command_prompt_agent_wrapper",
        "gwt-terminal lib gwt_terminal pty::windows_spawn::tests -- --test-threads=1",
        "gwt lib gwt cli::hook::runtime_state::tests::raw_monitor_input_ -- --nocapture | tee \"$RUNNER_TEMP/raw-monitor-hook.log\"",
        "gwt-agent lib gwt_agent claude_child_session_marker -- --test-threads=1",
        "gwt test ci_contracts windows_binary_subsystem_test:: -- --test-threads=1",
        "gwt test ci_contracts ci_concurrency_contract_test::windows_diagnostic_selftest_keeps_secret_sentinels_private -- --exact --test-threads=1",
        "gwt test runtime_tests pty_start_gate_console_test:: -- --test-threads=1",
        "gwt-terminal test pty_start_gate_test -- --test-threads=1",
        "gwt bin gwt scheduled_tick_is_single_flight_per_canonical_project_scope -- --test-threads=1",
        "gwt bin gwt scheduled_tick_drives_disabled_claim_cleanup_without_scanning -- --test-threads=1",
        "gwt bin gwt scheduled_tick_advances_autonomous_launch_without_an_external_daemon -- --test-threads=1",
        "gwt bin gwt app_runtime_local_driver_ -- --test-threads=1",
        "gwt bin gwt app_runtime::tests::scheduler_claim_tests::app_runtime_full_scheduler_scan_migrates_legacy_git_failure_and_persists_marker -- --exact --test-threads=1",
        "gwt bin gwt app_runtime::tests::scheduler_handoff_tests::issue_3852_stop_close_requeue_launch_now_materializes_an_active_successor -- --exact --test-threads=1",
        "gwt lib gwt local_fallback_lease -- --test-threads=1",
        "gwt lib gwt cli::issue::tests::windows_launch_now_ -- --test-threads=1",
        "gwt lib gwt cli::issue::tests::immediate_scan_delivery_never_claims_an_unacknowledged_schedule -- --exact --test-threads=1",
        "gwt lib gwt cli::pane::tests::pane_websocket_request_carries_the_agent_capability_in_authorization -- --exact --test-threads=1",
        "gwt lib gwt cli::pane::tests::scheduler_scan_client_ -- --test-threads=1",
        // Issue #7451: shared machine admission under unknown and stale observations.
        "gwt lib gwt machine_agent_admission::tests::uncertain_manual_observation_refuses_but_auto_preserves_existing_admission -- --exact --test-threads=1",
        "gwt lib gwt session_inventory::tests::issue_5644_expired_inventory_is_uncertain_instead_of_empty -- --exact --test-threads=1",
        "gwt bin gwt embedded_server::tests::authenticated_monitor_scan_routes_scope_guard_and_result_only_to_origin_socket -- --exact --test-threads=1",
        "gwt bin gwt authenticated_pm_scan_now_ -- --test-threads=1",
        "gwt bin gwt authenticated_scan_now_ -- --test-threads=1",
        "gwt test coordination_tests scheduler_protocol_test::frontend_scheduler_events_use_snake_case_wire_shape -- --exact --test-threads=1",
        "gwt test coordination_tests scheduler_protocol_test::agent_scheduler_scan_ -- --test-threads=1",
        "gwt test runtime_tests agent_process_resolution_contract_test::",
        "gwt lib gwt cli::daemon::transport -- --test-threads=1",
        "gwt lib gwt cli::daemon::client -- --test-threads=1",
        "gwt lib gwt cli::daemon::tests -- --test-threads=1",
        "gwt lib gwt daemon_subscriber -- --test-threads=1",
        "gwt lib gwt daemon_subscriber::project_owner_tests::explicit_quit_retries_an_endpoint_published_during_delivery -- --exact --test-threads=1 |",
        "gwt lib gwt daemon_supervisor -- --test-threads=1",
        "gwt lib gwt process::tests -- --test-threads=1",
        "gwt-core lib gwt_core daemon_pipe_name -- --test-threads=1",
        "gwt lib gwt cli::verification_record::tests::verification_records_exit_while_grandchild_holds_output -- --exact --test-threads=1",
        "gwt lib gwt cli::verification_record::tests::windows_verify_run_launches_bare_npm_global_pnpm -- --exact --test-threads=1",
        "gwt lib gwt cli::verification_lease:: -- --test-threads=1",
        "gwt lib gwt cli::verification_record::driver:: -- --test-threads=1",
        "gwt test cli_contracts verification_driver_cli_test:: -- --test-threads=1",
        "gwt test cli_contracts verification_lease_cli_test::deferred_fifo_survives_status_read_contention_and_new_processes -- --exact --nocapture",
        "gwt lib gwt cli::issue::tests::monitor_wait_ -- --test-threads=1",
        "gwt lib gwt scheduler::tests::wait_declaration_ -- --test-threads=1",
        "gwt lib gwt scheduler::tests::agent_status_projects_the_wait_declaration -- --exact --test-threads=1",
        "gwt test startup_tray_performance startup_metric_and_native_command_contract -- --exact --test-threads=1 --nocapture",
        "gwt bin gwt app_runtime::tests::workspace_resume_tests::startup_restore_update_marker_1500_sessions_bounds_git_spawns -- --exact --test-threads=1",
        "gwt lib gwt cli::env::tests::dispatch_json_envelope_hook_doctor_can_repair_missing_managed_configs -- --exact --test-threads=1 --nocapture",
        "gwt lib gwt cli::env::tests::dispatch_json_envelope_hook_health_returns_managed_health_json -- --exact --test-threads=1 --nocapture",
        "gwt lib gwt cli::env::tests::hook_doctor_repair_does_not_persist_path_local_build_binary -- --exact --test-threads=1 --nocapture",
        "gwt lib gwt cli::env::tests::new_for_hooks_keeps_detached_cache_root -- --exact --test-threads=1 --nocapture",
        "gwt lib gwt cli::env::tests::owner_runtime_override_requires_complete_explicit_loopback_environment -- --exact --test-threads=1 --nocapture",
        "gwt lib gwt cli::execution_state::tests::command::repair_recovers_mirror_pointer_partial_authority_advertised_by_status -- --exact --test-threads=1 --nocapture",
        "gwt lib gwt cli::execution_state::tests::command::repair_recovers_malformed_mirror_only_ecr -- --exact --test-threads=1 --nocapture",
        "gwt bin gwt app_runtime::tests::continuation_authority_tests::continue_work_nonlocal_liveness_distinguishes_live_dead_and_stopped_owners -- --exact --test-threads=1 --nocapture",
        "gwt bin gwt tests::powershell_agent_wrapper_quotes_spaced_path_and_single_quotes -- --exact --test-threads=1 --nocapture",
        "gwt bin gwt app_runtime::tests::continuation_completion_tests::agent_use_converges_legacy_config_to_explicit_hook_binary_pin -- --exact --test-threads=1 --nocapture",
        "gwt test hook_contracts hook_health_test::managed_hook_health_understands_runtime_indirect_fallbacks -- --exact --test-threads=1 --nocapture",
        "gwt test hook_contracts hook_health_test::managed_hook_health_understands_all_provider_runtime_indirect_fallbacks -- --exact --test-threads=1 --nocapture",
        "gwt test cli_contracts discussion_cli_test::discussion_update_creates_single_canonical_discussions_file -- --exact --test-threads=1 --nocapture",
        "gwt test cli_contracts memory_cli_test::memory_add_writes_to_machine_local_work_notes -- --exact --test-threads=1 --nocapture",
        "gwt test cli_contracts gwtd_cli_test::auto_feedback_real_worker_has_no_consent_auth_process_or_raw_sinks -- --exact --test-threads=1 --nocapture",
    ];
    assert_eq!(expected_filters.len(), 80);
    expected_filters.sort_unstable();
    actual_filters.sort_unstable();
    assert_eq!(actual_filters, expected_filters);
}

/// Issue #4134 AC-2: four matrix shards each paid a 279s cold build to run
/// 137s of tests. The installed-only job still builds once, runs both
/// providers, and attributes a failure to its provider. Operational binaries
/// are restored after the tests, whose feature graph enables test-only guards.
#[test]
fn windows_agent_launch_e2e_builds_once_and_runs_installed_providers() {
    use serde_yaml::Value;

    let workflow = read(TEST_WORKFLOW);
    let job = job_body(&workflow, AGENT_LAUNCH_JOB);
    assert!(
        !job.contains("matrix:"),
        "the installed provider cases share one cold build, so the job \
         must not fan out over a matrix (Issue #4134 AC-2)"
    );
    let build_at = job
        .find("cargo test -p gwt --test windows_agent_launch_e2e --no-run")
        .expect("the agent-launch job must build the E2E binary once, on its own step");
    let run_at = job
        .find("cargo test -p gwt --test windows_agent_launch_e2e -- --ignored")
        .expect("the agent-launch job must still run the deterministic E2E");
    assert!(
        build_at < run_at,
        "the shared build must precede the installed provider loop"
    );
    assert!(
        job.contains("for provider in codex claude; do"),
        "the shared launch job must run both installed providers"
    );
    assert!(
        job.contains("::error::"),
        "collapsing the matrix must not cost per-provider attribution; a \
         failing provider has to annotate itself"
    );
    assert!(
        job.contains("status=1"),
        "the loop must keep the matrix's fail-fast: false semantics and run \
         every provider before failing"
    );
    let doc: Value = serde_yaml::from_str(&workflow).expect("Test workflow");
    let agent_job = &doc["jobs"]["test-windows-agent-launch-e2e"];
    assert!(agent_job["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null());
    let steps = agent_job["steps"].as_sequence().unwrap();
    let last_test = steps
        .iter()
        .rposition(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("cargo test"))
        })
        .unwrap();
    assert!(
        steps[..=last_test].iter().all(|step| !step["run"]
            .as_str()
            .is_some_and(|run| run.contains("cargo build"))),
        "share the integration build before tests; restore operational binaries only after tests"
    );
    let cargo_steps: Vec<_> = steps
        .iter()
        .filter(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("cargo test"))
        })
        .collect();
    assert_eq!(cargo_steps.len(), 3);
    let preparation = cargo_steps[0];
    assert_eq!(preparation["shell"], "bash");
    assert_eq!(preparation["timeout-minutes"], 30);
    assert_eq!(
        job.matches("install-playwright-browsers.sh browsers")
            .count(),
        1
    );
    // Execute the workflow body: both commands must overlap and be joined,
    // including when either fails. The FIFO avoids scheduling-time assertions.
    #[cfg(unix)]
    {
        let prepare = preparation["run"].as_str().unwrap();
        let probe = r#"
mkfifo "$PROBE_DIR/ready" "$PROBE_DIR/release"
exec 3<>"$PROBE_DIR/ready"
exec 4<>"$PROBE_DIR/release"
bash() {
    test "$*" = 'scripts/install-playwright-browsers.sh browsers' || return 98
    printf 'ready\n' >&3
    read -r -t 5 -u 4 || return 97
    touch "$PROBE_DIR/browser-finished"
    return "$BROWSER_EXIT"
}
cargo() {
    test "$*" = 'test -p gwt --test windows_agent_launch_e2e --no-run' || return 98
    read -r -t 5 -u 3 || return 97
    printf 'release\n' >&4
    touch "$PROBE_DIR/build-finished"
    return "$BUILD_EXIT"
}
"#;
        for (build_exit, browser_exit, expected) in
            [(0, 0, 0), (17, 0, 17), (0, 19, 19), (17, 19, 17)]
        {
            let dir = tempfile::tempdir().unwrap();
            let result = gwt_core::process::resolved_command(
                gwt_core::process::ProcessPlanRequest::new("bash"),
            )
            .unwrap()
            .args(["-e", "-o", "pipefail", "-c"])
            .arg(format!("{probe}\n{prepare}"))
            .env("PROBE_DIR", dir.path())
            .env("BUILD_EXIT", build_exit.to_string())
            .env("BROWSER_EXIT", browser_exit.to_string())
            .output()
            .unwrap();
            assert_eq!(result.status.code(), Some(expected), "{result:?}");
            for marker in ["build-finished", "browser-finished"] {
                assert!(dir.path().join(marker).exists(), "{marker}");
            }
        }
    }
    assert!(cargo_steps
        .iter()
        .all(|step| step["env"]["CARGO_PROFILE_DEV_DEBUG"].as_str() == Some("0")));
    assert!(steps.iter().all(|step| {
        step["uses"].as_str() != Some("Swatinem/rust-cache@v2")
            || step["env"]["CARGO_PROFILE_DEV_DEBUG"].is_null()
    }));
    let providers = cargo_steps
        .iter()
        .find_map(|step| {
            let run = step["run"].as_str()?;
            run.contains("--ignored").then_some(run)
        })
        .unwrap();
    assert!(providers.contains("providers=(codex claude)"));
    assert!(providers.contains("pids=()"));
    assert!(providers.contains("2>&1 &"));
    assert!(providers.contains("pids+=(\"$!\")"));
    assert!(providers.contains("for index in \"${!pids[@]}\"; do"));
    assert!(providers.contains("provider=\"${providers[$index]}\""));
    assert!(providers.contains("if wait \"${pids[$index]}\"; then"));
    assert!(providers.contains("cat \"$RUNNER_TEMP/windows-agent-${provider}.log\""));
    assert!(providers.contains("exit \"$status\""));
}
