//! Coverage and lint must run independently under separate required CI checks.

use serde_yaml::Value;

fn workflow(name: &str) -> Value {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    serde_yaml::from_str(
        &std::fs::read_to_string(root.join(".github/workflows").join(name)).unwrap(),
    )
    .unwrap()
}

const WINDOWS_LIVE_JOB: &str = "test-windows-live";
const WINDOWS_LIVE_STEPS: [&str; 4] = [
    "Build checkout binaries for Windows cold restart",
    "Verify Windows Works cold restart in both themes",
    "Verify shared machine slot return across two projects in both themes",
    "Retain Windows cold restart evidence",
];

/// Issue #5170: `Test (Windows agent launch)` decided the Test workflow in 6
/// of 16 pull request runs on 2026-12-10 (p50 22.0 minutes). It built the
/// provider E2E, ran it, rebuilt the operational binaries, and only then ran
/// the two live browser checks. The browser checks own a job that starts with
/// the provider E2E instead of after it; `Test (Rust, Windows)` requires it.
#[test]
fn windows_live_browser_checks_own_a_job_required_by_rust_windows() {
    let document = workflow("test.yml");
    let jobs = &document["jobs"];
    let live = &jobs[WINDOWS_LIVE_JOB];
    let agent = &jobs["test-windows-agent-launch-e2e"];
    assert_eq!(live["name"], "Test (Windows live browser checks)");
    assert_eq!(live["needs"], "source-sync");
    assert_eq!(live["if"], agent["if"]);
    assert_eq!(live["runs-on"], "windows-latest");
    assert!(live["continue-on-error"].is_null());
    assert!(live["strategy"].is_null());
    let steps = live["steps"].as_sequence().unwrap();
    let agent_steps = agent["steps"].as_sequence().unwrap();
    for name in WINDOWS_LIVE_STEPS {
        assert!(steps.iter().any(|step| step["name"] == name), "{name}");
        assert!(
            agent_steps.iter().all(|step| step["name"] != name),
            "{name} must not lengthen the provider launch job"
        );
    }
    // Same shared dependency cache as the other Windows jobs.
    assert!(steps.iter().any(|step| {
        step["uses"]
            .as_str()
            .is_some_and(|uses| uses.starts_with("Swatinem/rust-cache@"))
            && step["with"]["shared-key"] == "windows-workspace"
    }));
    let retain = steps
        .iter()
        .find(|step| step["name"] == "Retain Windows cold restart evidence")
        .unwrap();
    assert_eq!(retain["if"], "${{ always() }}");
    assert_eq!(retain["with"]["name"], "windows-works-cold-restart");
    let paths = retain["with"]["path"].as_str().unwrap();
    for path in [
        "crates/gwt/playwright/test-results/",
        "windows-works-headed.json",
        "windows-shared-pool-headed.json",
    ] {
        assert!(paths.contains(path), "{path}");
    }

    // A documentation-only change skips the job, as it did inside the provider
    // launch job; any other outcome than success fails the required check.
    let gate = &jobs["test-windows-required"];
    assert!(gate["needs"]
        .as_sequence()
        .unwrap()
        .iter()
        .any(|need| need == WINDOWS_LIVE_JOB));
    let require = gate["steps"][0].clone();
    assert_eq!(
        require["env"]["LIVE_RESULT"],
        "${{ needs.test-windows-live.result }}"
    );
    assert_eq!(
        require["env"]["DOCS_ONLY"],
        "${{ needs.source-sync.outputs.docs_only }}"
    );
    let run = require["run"].as_str().unwrap();
    let check = run
        .lines()
        .find(|line| line.contains("LIVE_RESULT") && line.contains("test "))
        .unwrap();
    assert!(
        check.contains("\"$DOCS_ONLY\" = true") && check.contains("\"$LIVE_RESULT\" = skipped")
    );
    #[cfg(unix)]
    for (result, docs_only, passes) in [
        ("success", "", true),
        ("success", "true", true),
        ("skipped", "true", true),
        ("skipped", "", false),
        ("skipped", "false", false),
        ("failure", "true", false),
        ("cancelled", "true", false),
    ] {
        let status =
            gwt_core::process::resolved_command(gwt_core::process::ProcessPlanRequest::new("bash"))
                .unwrap()
                .args(["-e", "-o", "pipefail", "-c", check])
                .env("LIVE_RESULT", result)
                .env("DOCS_ONLY", docs_only)
                .status()
                .unwrap();
        assert_eq!(status.success(), passes, "{result} / {docs_only:?}");
    }
    assert!(document["jobs"]["report-post-merge-failure"]["needs"]
        .as_sequence()
        .unwrap()
        .iter()
        .any(|need| need == WINDOWS_LIVE_JOB));
}

/// `cargo test` arms test-gh-guard in the binaries it emits. The live job
/// never runs it, so its one build produces the operational binaries the
/// browser uses, while the Chromium download overlaps the build.
#[test]
fn windows_cold_restart_uses_operational_binaries_built_in_its_own_job() {
    let document = workflow("test.yml");
    let steps = document["jobs"][WINDOWS_LIVE_JOB]["steps"]
        .as_sequence()
        .unwrap();
    for step in steps {
        let run = step["run"].as_str().unwrap_or_default();
        assert!(!run.contains("cargo test") && !run.contains("nextest"));
    }
    let position = |name: &str| steps.iter().position(|step| step["name"] == name).unwrap();
    let restore = position("Build checkout binaries for Windows cold restart");
    assert!(restore < position("Verify Windows Works cold restart in both themes"));
    let preparation = &steps[restore];
    assert_eq!(preparation["shell"], "bash");
    assert_eq!(preparation["timeout-minutes"], 30);
    assert_eq!(preparation["env"]["CARGO_PROFILE_DEV_DEBUG"], "0");
    let build = preparation["run"].as_str().unwrap();
    assert!(
        build
            .find("cargo build -p gwt --example exact_relaunch_capacity")
            .unwrap()
            < build
                .find("cargo build -p gwt --bin gwt --bin gwtd")
                .unwrap()
    );
    // Execute the workflow body: the download and the build must overlap and
    // be joined, including when either fails. The FIFO avoids
    // scheduling-time assertions.
    #[cfg(unix)]
    {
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
    case "$*" in
        'build -p gwt --example exact_relaunch_capacity')
            read -r -t 5 -u 3 || return 97
            printf 'release\n' >&4
            touch "$PROBE_DIR/example-finished"
            return "$EXAMPLE_EXIT" ;;
        'build -p gwt --bin gwt --bin gwtd')
            touch "$PROBE_DIR/binaries-finished"
            return "$BUILD_EXIT" ;;
        *) return 98 ;;
    esac
}
"#;
        for (example_exit, build_exit, browser_exit, expected) in [
            (0, 0, 0, 0),
            (0, 17, 0, 17),
            (0, 0, 19, 19),
            (0, 17, 19, 17),
            (23, 0, 0, 23),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let result = gwt_core::process::resolved_command(
                gwt_core::process::ProcessPlanRequest::new("bash"),
            )
            .unwrap()
            .args(["-e", "-o", "pipefail", "-c"])
            .arg(format!("{probe}\n{build}"))
            .env("PROBE_DIR", dir.path())
            .env("EXAMPLE_EXIT", example_exit.to_string())
            .env("BUILD_EXIT", build_exit.to_string())
            .env("BROWSER_EXIT", browser_exit.to_string())
            .output()
            .unwrap();
            assert_eq!(result.status.code(), Some(expected), "{result:?}");
            // A failed example build never produces the binaries.
            let binaries = dir.path().join("binaries-finished").exists();
            assert_eq!(binaries, example_exit == 0, "{result:?}");
            for marker in ["example-finished", "browser-finished"] {
                assert!(dir.path().join(marker).exists(), "{marker}");
            }
        }
    }
}

/// Issue #5170: each theme of the shared machine slot check spends most of its
/// time waiting on the Monitor's own retry, in a fixture with its own HOME and
/// ports. The two themes therefore run side by side; the cold restart check,
/// which measures startup itself, stays serial.
#[test]
fn windows_shared_slot_check_runs_both_themes_side_by_side() {
    let document = workflow("test.yml");
    let steps = document["jobs"][WINDOWS_LIVE_JOB]["steps"]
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
        "--project=chromium-dark --project=chromium-light --workers=2 --retries=0 --headed --trace=on",
        "headed_e2e_reporter.cjs",
        "chromium_dark_passed: 1, chromium_light_passed: 1, failed: 0, status: \"passed\"",
    ] {
        assert!(run.contains(argument), "missing {argument}");
    }
    let cold = step("Verify Windows Works cold restart in both themes")["run"]
        .as_str()
        .unwrap();
    assert!(cold.contains(
        "--project=chromium-dark --project=chromium-light --workers=1 --retries=0 --headed --trace=on"
    ));
}

#[test]
fn exact_head_home_guards_skip_unavailable_pre_feature_helpers() {
    for (file, jobs) in [
        (
            "test.yml",
            &["test-windows-rust", "test-windows-rust-lib"][..],
        ),
        ("coverage.yml", &["coverage-shard"][..]),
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
    for event in ["push", "pull_request", "merge_group"] {
        assert!(caller["on"].get(event).is_some());
    }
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
    assert_eq!(
        coverage["jobs"]["rust-coverage"]["needs"],
        serde_yaml::from_str::<Value>("[coverage-shard, specs-only]").unwrap()
    );
    assert_eq!(
        coverage["jobs"]["rust-coverage"]["if"],
        "${{ always() && needs.specs-only.outputs.specs_only != 'true' }}"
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
    let download = steps
        .iter()
        .find(|s| s["name"] == "Download pre-shard head summary")
        .unwrap();
    assert_eq!(download["with"]["name"], "workspace-tests-1");
    assert_eq!(
        download["with"]["path"],
        "target/coverage-shards/workspace-tests-1"
    );
    assert!(steps
        .iter()
        .any(|s| s["run"].as_str() == Some("test \"$COVERAGE_SHARDS_RESULT\" = success")));
    assert!(steps.iter().any(|s| s["run"].as_str()
        == Some("python3 scripts/ci_workspace_tests.py target/coverage-shards --shards 6")));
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

#[test]
fn coverage_keeps_pre_shard_pr_heads_on_their_supported_full_workspace_transport() {
    let coverage = workflow("coverage.yml");
    for job in ["coverage-shard", "rust-coverage"] {
        let steps = coverage["jobs"][job]["steps"].as_sequence().unwrap();
        let mode = steps.iter().find(|s| s["id"] == "transport").unwrap();
        let run = mode["run"].as_str().unwrap();
        assert!(run.contains("git show HEAD:.github/workflows/coverage.yml"));
        assert!(run.contains("grep -q '^  coverage-shard:'"));
        assert!(run.contains("sharded=true") && run.contains("sharded=false"));
        assert!(!run.contains("|| true"));
    }
    let steps = coverage["jobs"]["coverage-shard"]["steps"]
        .as_sequence()
        .unwrap();
    let legacy = steps
        .iter()
        .find(|s| s["name"] == "Run pre-shard head coverage")
        .unwrap();
    assert_eq!(
        legacy["if"],
        "${{ steps.transport.outputs.sharded == 'false' && matrix.shard == 1 }}"
    );
    let run = legacy["run"].as_str().unwrap();
    assert!(run.contains("node scripts/coverage-summary.mjs --output-path target/coverage-export/coverage-summary.json --nextest -- --workspace --all-features"));
    assert!(!run.contains("--partition") && !run.contains("--export-dir"));
    assert_eq!(legacy["env"]["NEXTEST_PROFILE"], "coverage");
    let legacy_lcov = steps
        .iter()
        .find(|s| s["name"] == "Generate pre-shard head lcov")
        .unwrap();
    let run = legacy_lcov["run"].as_str().unwrap();
    assert!(run.contains("coverage-summary.json.profiles.json"));
    assert!(run.contains("--failure-mode all"));
    assert!(run.contains("--lcov --output-path target/coverage-export/lcov.info"));
    let steps = coverage["jobs"]["rust-coverage"]["steps"]
        .as_sequence()
        .unwrap();
    for name in [
        "Verify the complete workspace test union",
        "Generate workspace summary",
    ] {
        let step = steps.iter().find(|s| s["name"] == name).unwrap();
        assert_eq!(
            step["if"],
            "${{ steps.transport.outputs.sharded == 'true' }}"
        );
    }
    let legacy = steps
        .iter()
        .find(|s| s["name"] == "Restore pre-shard head summary")
        .unwrap();
    assert_eq!(
        legacy["if"],
        "${{ steps.transport.outputs.sharded == 'false' }}"
    );
    assert_eq!(legacy["run"], "cp target/coverage-shards/workspace-tests-1/coverage-summary.json target/coverage-summary.json");
    for step in steps.iter().filter(|s| {
        s["name"]
            .as_str()
            .is_some_and(|n| n.starts_with("Enforce coverage"))
    }) {
        assert!(
            step.get("if").is_none(),
            "both transports must enforce the same thresholds"
        );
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
    let shard = &coverage["jobs"]["coverage-shard"];
    assert_eq!(shard["strategy"]["fail-fast"], false);
    assert_eq!(
        shard["strategy"]["matrix"]["shard"],
        serde_yaml::from_str::<Value>("[1, 2, 3, 4, 5, 6]").unwrap()
    );
    assert_eq!(coverage["env"]["CARGO_PROFILE_DEV_DEBUG"], "0");
    assert_eq!(coverage["env"]["CARGO_PROFILE_TEST_DEBUG"], "0");
    let steps = shard["steps"].as_sequence().unwrap();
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
    let cache = steps
        .iter()
        .find(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|s| s.starts_with("Swatinem/rust-cache@"))
        })
        .unwrap();
    assert_eq!(cache["with"]["workspaces"], ". -> target/llvm-cov-target");
    assert_eq!(
        cache["with"]["cache-workspace-crates"].as_bool(),
        Some(true)
    );
    assert_eq!(cache["with"]["key"], "coverage-instrumented-workspace-v2");
    let saves = cache["with"]["save-if"].as_str().unwrap();
    assert!(saves.contains("github.ref == 'refs/heads/develop'"));
    assert!(saves.contains("github.event_name == 'schedule'"));
    assert!(saves.contains("github.event_name == 'workflow_dispatch'"));
    assert!(saves.contains("matrix.shard == 1"));
    assert!(cache["if"]
        .as_str()
        .unwrap()
        .contains("steps.cache-mode.outputs.rolling != 'true'"));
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
    let save = steps
        .iter()
        .find(|s| s["uses"] == "actions/cache/save@v6")
        .unwrap();
    assert_eq!(
        save["with"]["key"],
        "${{ steps.instrumented-cache.outputs.cache-primary-key }}"
    );
    assert_eq!(save["with"]["path"], restore["with"]["path"]);
    let guard = save["if"].as_str().unwrap();
    assert!(guard.contains("steps.cache-source.outputs.cacheable == 'true'"));
    assert!(guard.contains("github.ref == 'refs/heads/develop'"));
    assert!(guard.contains("matrix.shard == 1"));
    assert!(steps
        .iter()
        .any(|s| s["with"]["tool"].as_str() == Some("cargo-nextest@0.9.146")));
    let summary = steps
        .iter()
        .find(|s| s["name"] == "Run and export coverage shard")
        .unwrap();
    assert_eq!(
        summary["run"].as_str().unwrap(),
        concat!(
            "GWT_COVERAGE_REVISION=\"$(git rev-parse HEAD)\"\n",
            "export GWT_COVERAGE_REVISION\n",
            "node scripts/coverage-summary.mjs --nextest --partition slice:${{ matrix.shard }}/6 --export-dir target/coverage-export -- --workspace --all-features\n"
        )
    );
    assert_eq!(summary["env"]["LLVM_PROFILE_FILE_NAME"], "gwt-%8m.profraw");
    assert_eq!(summary["env"]["NEXTEST_PROFILE"], "coverage");
    assert!(steps
        .iter()
        .any(|s| s["with"]["name"].as_str() == Some("workspace-tests-${{ matrix.shard }}")));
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
