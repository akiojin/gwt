//! Coverage and lint must run independently under separate required CI checks.

use serde_yaml::Value;

fn workflow(name: &str) -> Value {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    serde_yaml::from_str(
        &std::fs::read_to_string(root.join(".github/workflows").join(name)).unwrap(),
    )
    .unwrap()
}

#[test]
fn windows_cold_restart_restores_operational_binaries_after_cargo_tests() {
    let document = workflow("test.yml");
    let steps = document["jobs"]["test-windows-agent-launch-e2e"]["steps"]
        .as_sequence()
        .unwrap();
    let last_test = steps
        .iter()
        .rposition(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("cargo test"))
        })
        .unwrap();
    let restore = steps
        .iter()
        .position(|step| step["name"] == "Build checkout binaries for Windows cold restart")
        .unwrap();
    let browser = steps
        .iter()
        .position(|step| step["name"] == "Verify Windows Works cold restart in both themes")
        .unwrap();
    assert!(
        last_test < restore && restore < browser,
        "cargo test arms test-gh-guard; restore operational binaries before headed verification"
    );
    let build = steps[restore]["run"].as_str().unwrap();
    assert!(
        build
            .find("cargo build -p gwt --example exact_relaunch_capacity")
            .unwrap()
            < build
                .find("cargo build -p gwt --bin gwt --bin gwtd")
                .unwrap()
    );
}

/// Issue #5170: each theme of the shared machine slot check spends most of its
/// time waiting on the Monitor's own retry, in a fixture with its own HOME and
/// ports. The two themes therefore run side by side; the cold restart check,
/// which measures startup itself, stays serial.
#[test]
fn windows_shared_slot_check_runs_both_themes_side_by_side() {
    let document = workflow("test.yml");
    let steps = document["jobs"]["test-windows-agent-launch-e2e"]["steps"]
        .as_sequence()
        .unwrap();
    let step = |name: &str| steps.iter().find(|step| step["name"] == name).unwrap();
    let shared = step("Verify shared machine slot return across two projects in both themes");
    assert!(shared["if"].is_null());
    assert!(shared["continue-on-error"].is_null());
    assert_eq!(shared["env"]["GWT_PLAYWRIGHT_QUEUE_LAUNCH"], "1");
    let run = shared["run"].as_str().unwrap();
    for argument in [
        "issue-queue-launch-live.spec.ts",
        "--grep 'Issue #7451 shared HOME returns one machine slot'",
        "--project=chromium-dark --project=chromium-light --workers=2 --retries=0 --trace=on",
        "headed_e2e_reporter.cjs",
        "chromium_dark_passed: 1, chromium_light_passed: 1, failed: 0, status: \"passed\"",
    ] {
        assert!(run.contains(argument), "missing {argument}");
    }
    let cold = step("Verify Windows Works cold restart in both themes")["run"]
        .as_str()
        .unwrap();
    assert!(cold.contains(
        "--project=chromium-dark --project=chromium-light --workers=1 --retries=0 --trace=on"
    ));
    // Issue #9937: the report counts measured headless Chromium only.
    assert!(!run.contains("--headed") && !cold.contains("--headed"));
}

#[test]
fn exact_head_home_guards_skip_unavailable_pre_feature_helpers() {
    for (file, jobs) in [
        (
            "test.yml",
            &["test-windows-rust", "test-windows-rust-lib"][..],
        ),
        ("coverage.yml", &["rust-coverage"][..]),
    ] {
        let document = workflow(file);
        for job in jobs {
            let steps = document["jobs"][job]["steps"].as_sequence().unwrap();
            let snapshot = steps
                .iter()
                .find(|step| step["id"] == "home-guard")
                .unwrap();
            assert_eq!(
                snapshot["if"], "${{ hashFiles('scripts/ci_home_guard.py') != '' }}",
                "{file}/{job}: a pre-feature PR head does not contain the helper"
            );
            let check = steps
                .iter()
                .find(|step| step["name"] == "Check tests left real HOME project stores unchanged")
                .unwrap();
            assert_eq!(
                check["if"],
                "${{ !cancelled() && steps.home-guard.outcome == 'success' }}"
            );
        }
    }
}

#[test]
fn pr_coverage_and_lint_run_independently_under_stable_check_names() {
    let coverage = workflow("coverage.yml");
    assert!(
        coverage["on"].get("workflow_call").is_some(),
        "coverage must be callable by PR CI"
    );
    let lint = workflow("lint.yml");
    assert!(lint["jobs"].get("coverage").is_none());
    let caller = workflow("coverage-ci.yml");
    // FR-030: it stops a change into develop, and runs nowhere else.
    let events: Vec<_> = caller["on"].as_mapping().unwrap().keys().collect();
    assert_eq!(events, ["pull_request", "merge_group"]);
    assert_eq!(
        serde_yaml::to_string(&caller["on"]["pull_request"]["branches"]).unwrap(),
        "- develop\n"
    );
    assert_eq!(
        caller["jobs"]["coverage"]["uses"],
        "./.github/workflows/coverage.yml"
    );
    assert!(caller["jobs"]["coverage"].get("name").is_none());
    assert!(caller["jobs"]["coverage"].get("needs").is_none());
    assert!(caller["jobs"]["coverage"].get("if").is_none());
    assert!(caller["jobs"]["coverage"]
        .get("continue-on-error")
        .is_none());
    assert_eq!(coverage["jobs"]["rust-coverage"]["name"], "Rust Coverage");
    // Issue #5170: a specs-only change is the one case that skips it.
    assert_eq!(coverage["jobs"]["rust-coverage"]["needs"], "specs-only");
    assert_eq!(
        coverage["jobs"]["rust-coverage"]["if"],
        "${{ !cancelled() && needs.specs-only.outputs.specs_only != 'true' }}"
    );
    assert!(coverage["jobs"]["rust-coverage"]
        .get("continue-on-error")
        .is_none());
    assert!(lint["jobs"]["lint"].get("needs").is_none());
    assert!(lint["jobs"]["lint"].get("if").is_none());
    assert_eq!(lint["jobs"]["lint"]["name"], "Clippy & Rustfmt");
    let steps = lint["jobs"]["lint"]["steps"].as_sequence().unwrap();
    assert!(!steps.iter().any(|step| step["run"]
        .as_str()
        .is_some_and(|run| run.contains("COVERAGE_RESULT"))));
}

#[test]
fn coverage_measures_the_requested_source_without_cancelling_its_caller() {
    let coverage = workflow("coverage.yml");
    let group = coverage["concurrency"]["group"].as_str().unwrap();
    assert!(group.starts_with("coverage-"));
    assert!(group.contains("github.event.pull_request.number || github.ref"));
    let steps = coverage["jobs"]["rust-coverage"]["steps"]
        .as_sequence()
        .unwrap();
    let checkout = steps
        .iter()
        .find(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|s| s.starts_with("actions/checkout@"))
        })
        .unwrap();
    let source = checkout["with"]["ref"].as_str().unwrap();
    assert!(source.contains("github.event.pull_request.head.sha"));
    assert!(source.contains("github.sha"));
    assert_ne!(source, "develop");
    for (threshold, scope) in [("90", "--scope"), ("80", "--scope-exclude")] {
        assert!(steps.iter().any(|s| s["run"].as_str().is_some_and(|run| run
            .contains("node scripts/check-coverage-threshold.mjs")
            && run.contains(threshold)
            && run.contains(scope))));
    }
}

/// pr-ci-throughput FR-025: one job builds, runs the whole inventory and
/// enforces both thresholds. A second coverage job would repeat the build or
/// wait for a runner of its own.
#[test]
fn coverage_is_measured_and_enforced_by_one_job() {
    let coverage = workflow("coverage.yml");
    let mut jobs: Vec<_> = coverage["jobs"]
        .as_mapping()
        .unwrap()
        .keys()
        .map(|id| id.as_str().unwrap())
        .collect();
    jobs.sort_unstable();
    assert_eq!(jobs, ["rust-coverage", "specs-only"]);
    let job = &coverage["jobs"]["rust-coverage"];
    assert!(job.get("strategy").is_none());
    let steps = job["steps"].as_sequence().unwrap();
    let position = |name: &str| steps.iter().position(|s| s["name"] == name).unwrap();
    let measure = position("Measure workspace coverage");
    for name in [
        "Enforce coverage threshold (gwt-core + gwt @ 90%)",
        "Enforce coverage floor (domain crates @ 80%)",
    ] {
        assert!(measure < position(name));
    }
    for step in &steps[measure..=position("Enforce coverage floor (domain crates @ 80%)")] {
        assert!(step.get("if").is_none() && step.get("continue-on-error").is_none());
    }
}

#[test]
fn rust_ci_uses_the_exact_repository_toolchain() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pin = std::fs::read_to_string(root.join("rust-toolchain.toml"))
        .expect("pin the repository Rust version in rust-toolchain.toml");
    let channel = pin
        .lines()
        .find_map(|line| line.trim().strip_prefix("channel = "))
        .and_then(|value| value.strip_prefix('"'))
        .and_then(|value| value.strip_suffix('"'))
        .expect("declare a quoted channel in rust-toolchain.toml");
    assert_eq!(channel.split('.').count(), 3, "pin an exact Rust release");
    assert!(channel
        .split('.')
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())));
    let expected = format!("dtolnay/rust-toolchain@{channel}");
    let mut toolchain_steps = 0;
    for entry in std::fs::read_dir(root.join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        if !matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("yml" | "yaml")
        ) {
            continue;
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        for line in raw.lines() {
            let line = line.trim();
            if let Some(action) = line.strip_prefix("- uses: dtolnay/rust-toolchain@") {
                toolchain_steps += 1;
                assert_eq!(
                    format!("dtolnay/rust-toolchain@{action}"),
                    expected,
                    "{} must match rust-toolchain.toml",
                    path.display()
                );
            }
            assert!(
                !line.contains("rustup run stable") && !line.contains("cargo +stable"),
                "{} must not bypass the repository pin: {line}",
                path.display()
            );
        }
    }
    assert!(toolchain_steps > 0, "expected Rust CI toolchain steps");
}

#[test]
fn coverage_caches_instrumented_builds_and_runs_the_full_inventory_with_nextest() {
    let coverage = workflow("coverage.yml");
    let job = &coverage["jobs"]["rust-coverage"];
    assert_eq!(coverage["env"]["CARGO_PROFILE_DEV_DEBUG"], "0");
    assert_eq!(coverage["env"]["CARGO_PROFILE_TEST_DEBUG"], "0");
    let steps = job["steps"].as_sequence().unwrap();
    assert!(
        steps.iter().any(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|action| action.starts_with("dtolnay/rust-toolchain@"))
                && step["with"]["components"]
                    .as_str()
                    .is_some_and(|components| {
                        components.split(',').any(|part| part.trim() == "rustfmt")
                    })
        }),
        "coverage workspace tests invoke cargo fmt --version"
    );
    let restore = steps
        .iter()
        .find(|s| s["id"] == "instrumented-cache")
        .unwrap();
    assert_eq!(restore["uses"], "actions/cache/restore@v6");
    let key = restore["with"]["key"].as_str().unwrap();
    assert!(key.ends_with("-${{ steps.cache-mode.outputs.revision }}"));
    assert!(key.contains("steps.cache-mode.outputs.compiler"));
    let paths = restore["with"]["path"].as_str().unwrap();
    assert!(paths.contains("target/llvm-cov-target"));
    assert!(paths.contains("target/coverage-cache-source.json"));
    assert!(!paths.contains("target/coverage-cache-inputs.json"));
    let restore_inputs = steps
        .iter()
        .find(|s| s["run"] == "python3 scripts/ci_coverage_cache.py restore")
        .unwrap();
    assert_eq!(
        restore_inputs["env"]["COVERAGE_CACHE_RESTORED"],
        "${{ steps.instrumented-cache.outputs.cache-matched-key }}"
    );
    // FR-030: a pull request only restores; coverage-cache.yml publishes, from
    // develop, the same build under the same key and paths.
    assert!(!steps.iter().any(|s| s["uses"] == "actions/cache/save@v6"));
    let warm = workflow("coverage-cache.yml");
    assert_eq!(warm["env"], coverage["env"]);
    let warm_steps = warm["jobs"]["warm-coverage"]["steps"]
        .as_sequence()
        .unwrap();
    let warm_step = |name: &str| warm_steps.iter().position(|s| s["name"] == name).unwrap();
    assert_eq!(
        warm_steps[warm_step("Restore instrumented workspace")]["with"],
        restore["with"]
    );
    let build = warm_step("Build the instrumented tests");
    assert_eq!(
        warm_steps[build]["run"].as_str().unwrap(),
        "cargo llvm-cov nextest --no-report --workspace --all-features -E 'none()' --no-tests=pass"
    );
    let save = warm_step("Save instrumented workspace");
    assert!(build < warm_step("Capture verified coverage inputs") && build < save);
    let save = &warm_steps[save];
    assert_eq!(save["uses"], "actions/cache/save@v6");
    assert_eq!(
        save["with"]["key"],
        "${{ steps.instrumented-cache.outputs.cache-primary-key }}"
    );
    assert_eq!(save["with"]["path"], restore["with"]["path"]);
    assert!(save["if"]
        .as_str()
        .unwrap()
        .contains("steps.cache-source.outputs.cacheable == 'true'"));
    for tool in ["dtolnay/rust-toolchain@", "taiki-e/install-action@"] {
        let used = |steps: &[Value]| -> Vec<Value> {
            steps
                .iter()
                .filter(|s| {
                    s["uses"]
                        .as_str()
                        .is_some_and(|uses| uses.starts_with(tool))
                })
                .cloned()
                .collect()
        };
        assert_eq!(
            used(warm_steps),
            used(steps),
            "{tool}: another compiler or runner"
        );
    }
    assert!(steps
        .iter()
        .any(|s| s["with"]["tool"].as_str() == Some("cargo-nextest@0.9.146")));
    let summary = steps
        .iter()
        .find(|s| s["name"] == "Measure workspace coverage")
        .unwrap();
    assert_eq!(
        summary["run"].as_str().unwrap(),
        "node scripts/coverage-summary.mjs --output-path target/coverage-summary.json --nextest -- --workspace --all-features"
    );
    assert_eq!(summary["env"]["LLVM_PROFILE_FILE_NAME"], "gwt-%8m.profraw");
    assert_eq!(summary["env"]["NEXTEST_PROFILE"], "coverage");
    let nextest: toml::Value =
        toml::from_str(include_str!("../../../.config/nextest.toml")).unwrap();
    assert_eq!(
        nextest["profile"]["coverage"]["test-threads"].as_integer(),
        Some(16)
    );
    assert_eq!(
        nextest["profile"]["coverage"]["junit"]["path"].as_str(),
        Some("junit.xml")
    );
}

#[test]
fn unused_dependency_check_blocks_the_required_lint_job() {
    let lint = workflow("lint.yml");
    let job = &lint["jobs"]["lint"];
    assert_eq!(job["name"], "Clippy & Rustfmt");
    let steps = job["steps"].as_sequence().unwrap();
    let install = steps
        .iter()
        .find(|step| step["with"]["tool"].as_str() == Some("cargo-machete@0.9.2"))
        .expect("install a pinned cargo-machete in the required lint job");
    assert_eq!(install["uses"], "taiki-e/install-action@v2");
    let check = steps
        .iter()
        .find(|step| step["run"].as_str() == Some("cargo machete --with-metadata crates"))
        .expect("check unused dependencies with Cargo metadata");
    assert!(
        job.get("if").is_none(),
        "the required lint job must always run"
    );
    // Issue #5170: a change whose files are all spec Markdown cannot change a
    // dependency, so that exact decision is the one condition allowed.
    for step in [install, check] {
        assert_eq!(
            step["if"].as_str(),
            Some("${{ steps.specs.outputs.specs_only != 'true' }}"),
            "the dependency gate must run for every change but a specs-only one"
        );
    }
    for entry in [job, install, check] {
        assert!(
            entry.get("continue-on-error").is_none(),
            "unused dependencies must fail the required lint job"
        );
    }
}

/// Issue #9159: the required dependency job judges crate licenses, and an
/// exception names one crate, one exact version, its license and a reason.
/// cargo-deny has no reason field for a license exception, so the reason is the
/// comment line right above the entry.
#[test]
fn rust_license_exceptions_name_an_exact_version_and_a_reason() {
    let lint = workflow("lint.yml");
    assert!(lint["jobs"]["audit"]["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .any(|step| step["run"] == "cargo deny check advisories licenses sources"));

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join("deny.toml")).unwrap();
    assert_eq!(license_exception_problems(&text), Vec::<String>::new());

    let config = |entries: &str| format!("[licenses]\nexceptions = [\n{entries}\n]\n");
    let good = "# Reviewed: data only.\n{ crate = \"a@=1.0.0\", allow = [\"X\"] },";
    assert!(license_exception_problems(&config(good)).is_empty());
    for bad in [
        "{ crate = \"a@=1.0.0\", allow = [\"X\"] },",
        "#\n{ crate = \"a@=1.0.0\", allow = [\"X\"] },",
        "# Reviewed.\n{ crate = \"a\", allow = [\"X\"] },",
        "# Reviewed.\n{ crate = \"a@1.0\", allow = [\"X\"] },",
        "# Reviewed.\n{ crate = \"a@=1.0.0\", allow = [] },",
        "# Reviewed.\n{ crate = \"a@=1.0.0\", allow = [\"X\"] }, { crate = \"b@=1.0.0\", allow = [\"X\"] },",
    ] {
        assert!(!license_exception_problems(&config(bad)).is_empty(), "{bad}");
    }
}

fn license_exception_problems(text: &str) -> Vec<String> {
    let config: toml::Value = toml::from_str(text).unwrap();
    let entries = config["licenses"]["exceptions"].as_array().unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut problems = Vec::new();
    for entry in entries {
        let name = entry["crate"].as_str().unwrap_or_default();
        if name
            .split_once("@=")
            .is_none_or(|(_, version)| version.split('.').count() < 3)
        {
            problems.push(format!("{name}: name one exact version, `crate@=x.y.z`"));
        }
        if entry["allow"].as_array().is_none_or(Vec::is_empty) {
            problems.push(format!("{name}: name the accepted license"));
        }
        let reason = lines
            .iter()
            .position(|line| line.starts_with(&format!("{{ crate = \"{name}\"")))
            .and_then(|index| lines[..index].last())
            .and_then(|line| line.strip_prefix('#'));
        if reason.is_none_or(|reason| reason.trim().is_empty()) {
            problems.push(format!(
                "{name}: give the reason in the comment line above it"
            ));
        }
    }
    problems
}
