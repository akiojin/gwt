//! Test-hygiene gates (SPEC #4551).
//!
//! These tests scan the workspace's own test code and fail when a known
//! flake mechanism is written. They exist because fixing flakes one at a
//! time did not work: 16 open issues accumulated over three and a half
//! months, every one of them discovered *after* CI went red.
//!
//! The following mechanisms are gated here:
//!
//! * **(A) wall-clock dependence** — a sub-100ms `Duration` literal in test
//!   code. Scheduling jitter on a saturated runner is measured in tens of
//!   milliseconds, so an assertion that assumes ordering inside that window
//!   cannot be made deterministic.
//!   Native index watcher delivery also has no clock bound, even at 30 seconds
//!   (Issue #4681). Direct start_watcher/recv_batch/timeout combinations are
//!   gated separately; retained real-OS integration probes need a reason.
//! * **(B) unlocked process-wide state** — `env::set_var` / `remove_var` /
//!   `set_current_dir` without holding the shared env lock. Those are
//!   process-global and stomp on sibling tests in the same binary.
//! * **(C) production probe deadlines** — test calls to
//!   `ResolvedContainerRuntime::resolve` start a real process under an internal
//!   deadline, even when the test contains no Duration literal. Retained
//!   process integration contracts need a reason; pure tests inject the probe.
//!   This lexical rule covers that known entrypoint, not aliases or indirect
//!   calls through arbitrary helpers.
//! * **(D) unchecked socket paths** — test binds must pass their path through
//!   `test_support::checked_socket_path`. This detects TMPDIR-dependent fixtures
//!   on Linux before they exceed the shorter macOS/BSD limit. Use the shared
//!   `socket_tempdir` root instead of fixing each test with its own `/tmp` path.
//! * **(E) process-env writes** — `env::set_var` / `remove_var` /
//!   `ScopedEnvVar::set|unset` in test code, even under the env lock
//!   (SPEC #4072). Production readers never take the lock, so the value leaks
//!   into whatever they read concurrently. Tests pin a value per thread with
//!   `ScopedEnvOverride` / `ScopedGwtHome` and production reads through
//!   `gwt_core::env`. Existing sites live in `process_env_baseline.txt`;
//!   an exception names its Issue: `allow-process-env #<issue> <reason>`.
//!
//! Existing violations are grandfathered in `test_hygiene_baseline.txt`, one
//! line per `<rule>|<file>|<context>`. The baseline only shrinks: a violation
//! in a context that is not listed fails, and a listed context that no longer
//! violates fails too. New, genuinely justified exceptions are declared
//! inline instead, on the offending line or the line above it:
//!
//! ```text
//! // test-hygiene: allow-short-duration polling interval, not an assertion deadline
//! // test-hygiene: allow-unlocked-env the whole binary is single-threaded
//! // test-hygiene: allow-native-watcher-deadline retained real-OS integration probe
//! // test-hygiene: allow-production-probe-deadline retained wrapper execution contract
//! ```
//!
//! The reason text is mandatory; a bare marker does not silence the gate.
//!
//! Issue #5669 also inventories explicit deadline constructs of any duration
//! in `coverage_time_dependencies.txt`. That separate list records existing
//! migration debt, not approval that the waits are sound. Coverage runs this
//! workspace target, so an unclassified addition or a stale inventory row
//! fails CI without changing the older, shrinking hygiene baseline.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use hygiene::{scan_source, target_sources, Lexed, Rule, SourceKind};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonicalize workspace root")
}

fn baseline_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/test_hygiene_baseline.txt")
}

/// SPEC #4072 grandfathers its process-env writes in a ledger of their own, so
/// the SPEC #4551 baseline above keeps its "never append" rule intact.
fn process_env_baseline_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/process_env_baseline.txt")
}

/// The ledger that grandfathers `rule`'s existing violations.
fn baseline_path_for(rule: Rule) -> PathBuf {
    if rule == Rule::ProcessEnvWrite {
        process_env_baseline_path()
    } else {
        baseline_path()
    }
}

fn read_baseline() -> BTreeSet<String> {
    [baseline_path(), process_env_baseline_path()]
        .iter()
        .flat_map(|path| {
            fs::read_to_string(path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// What one pass over the workspace sources found, for every gate at once.
///
/// nextest gives each test a process of its own, so a gate per test read and
/// lexed the whole workspace again: ten passes of CPU-bound work under
/// coverage instrumentation. The gates share this single pass instead.
#[derive(Default)]
struct WorkspaceScan {
    findings: Vec<hygiene::Finding>,
    time_dependencies: Vec<hygiene::TimeDependency>,
    /// `<file>:<line>: <snippet>` of HOME reads past the seam.
    production_home_reads: Vec<String>,
    test_home_reads: Vec<String>,
    /// Files of the domain crates that read the process env, with the number
    /// of reads.
    domain_env_reads: BTreeMap<String, usize>,
    /// Declared process-env exceptions, `<file>:<line> <issue and reason>`.
    process_env_exceptions: Vec<String>,
}

fn scan_workspace() -> WorkspaceScan {
    let root = workspace_root();
    let mut scan = WorkspaceScan::default();
    for source in target_sources(&root) {
        let file = source.relative_path.as_str();
        let text = fs::read_to_string(root.join(file))
            .unwrap_or_else(|error| panic!("read {file}: {error}"));
        let lexed = Lexed::new(&text);
        let located = |reads: Vec<(usize, String)>| {
            reads
                .into_iter()
                .map(|(line, snippet)| format!("{file}:{line}: {snippet}"))
                .collect::<Vec<_>>()
        };

        scan.findings.extend(scan_source(file, &lexed, source.kind));
        scan.time_dependencies
            .extend(hygiene::scan_time_dependencies(file, &lexed, source.kind));
        if source.kind == SourceKind::CfgTestBlocksOnly && file != HOME_SEAM {
            scan.production_home_reads
                .extend(located(hygiene::production_home_reads(&lexed)));
        }
        if source.kind == SourceKind::CfgTestBlocksOnly
            && DOMAIN_CRATES.iter().any(|domain| file.starts_with(domain))
            && !["tests.rs", "test_support.rs"]
                .iter()
                .any(|support| file.ends_with(support))
        {
            let reads = hygiene::production_env_reads(&lexed);
            if reads > 0 {
                scan.domain_env_reads.insert(file.to_string(), reads);
            }
        }
        if file != THIS_FILE {
            scan.test_home_reads
                .extend(located(hygiene::test_home_reads(&lexed, source.kind)));
        }
        for (index, line) in text.lines().enumerate() {
            if let Some((_, reason)) = line.split_once("test-hygiene: allow-process-env") {
                scan.process_env_exceptions
                    .push(format!("{file}:{} {}", index + 1, reason.trim()));
            }
        }
    }
    scan
}

// ---------------------------------------------------------------------------
// T-010: the scan itself has to reach real files before any rule matters.
// ---------------------------------------------------------------------------

#[test]
fn workspace_scan_reaches_integration_and_unit_test_sources() {
    let root = workspace_root();
    let sources = target_sources(&root);

    assert!(
        sources.len() > 100,
        "expected the workspace scan to enumerate many sources, got {}",
        sources.len()
    );

    let integration = sources
        .iter()
        .find(|source| source.relative_path == "crates/gwt-core/tests/test_hygiene_test.rs")
        .expect("this very test file must be part of the scanned corpus");
    assert_eq!(integration.kind, SourceKind::WholeFileIsTest);

    let unit = sources
        .iter()
        .find(|source| source.relative_path == "crates/gwt-core/src/test_support.rs")
        .expect("crate sources must be part of the scanned corpus");
    assert_eq!(unit.kind, SourceKind::CfgTestBlocksOnly);

    for source in &sources {
        assert!(
            root.join(&source.relative_path).is_file(),
            "enumerated source does not exist: {}",
            source.relative_path
        );
    }
}

/// A unit-test module declared as `#[cfg(test)] mod tests;` lives in its own
/// file, and nothing inside that file carries the attribute. Classifying it by
/// its contents therefore made the whole file unscannable, which is how
/// `crates/gwt/src/app_runtime/tests.rs` kept a `Duration::from_millis(25)`
/// with a green gate and no baseline row. The workspace has 15 such modules,
/// and several of the issues SPEC #4551 bundles live in them — which is exactly
/// the code the gate exists to cover.
#[test]
fn an_externally_declared_cfg_test_module_is_scanned_as_whole_file_test_code() {
    let root = workspace_root();
    let sources = target_sources(&root);

    let app_runtime = sources
        .iter()
        .find(|source| source.relative_path == "crates/gwt/src/app_runtime/tests.rs")
        .expect("`#[cfg(test)] mod tests;` files must be part of the scanned corpus");
    assert_eq!(
        app_runtime.kind,
        SourceKind::WholeFileIsTest,
        "a file that exists only because a `#[cfg(test)] mod` declaration names it \
         is test code from its first line"
    );

    // A production module sitting beside it must keep the narrow treatment.
    let production = sources
        .iter()
        .find(|source| source.relative_path == "crates/gwt/src/app_runtime/mod.rs")
        .expect("the declaring module is still a crate source");
    assert_eq!(production.kind, SourceKind::CfgTestBlocksOnly);
}

#[test]
fn runtime_behavior_modules_are_scanned_as_whole_file_test_code() {
    let sources = target_sources(&workspace_root());
    let runtime_tests: Vec<_> = sources
        .iter()
        .filter(|source| {
            source
                .relative_path
                .starts_with("crates/gwt/src/app_runtime/tests/")
                && source.relative_path.ends_with("_tests.rs")
        })
        .collect();
    assert!(
        !runtime_tests.is_empty(),
        "runtime behavior tests must live in externally declared test modules"
    );
    for source in runtime_tests {
        assert_eq!(
            source.kind,
            SourceKind::WholeFileIsTest,
            "{} must keep the hygiene gate over every test and fixture",
            source.relative_path
        );
    }
}

// ---------------------------------------------------------------------------
// Scanner unit tests — fixtures, so the rules themselves are covered without
// depending on whatever the workspace happens to contain today.
// ---------------------------------------------------------------------------

/// Findings for every rule except [`Rule::ProcessEnvWrite`]. Every env write
/// also trips that ledger rule, so the older fixtures, which count findings of
/// their own rule, stay focused; its own fixtures use [`scan_fixture_for`].
fn scan_fixture(text: &str) -> Vec<hygiene::Finding> {
    scan_source(
        "crates/demo/tests/demo.rs",
        &Lexed::new(text),
        SourceKind::WholeFileIsTest,
    )
    .into_iter()
    .filter(|finding| finding.rule != Rule::ProcessEnvWrite)
    .collect()
}

fn scan_fixture_for(rule: Rule, text: &str) -> Vec<hygiene::Finding> {
    scan_source(
        "crates/demo/tests/demo.rs",
        &Lexed::new(text),
        SourceKind::WholeFileIsTest,
    )
    .into_iter()
    .filter(|finding| finding.rule == rule)
    .collect()
}

#[test]
fn socket_fixtures_reject_ambient_tempdirs_even_when_bind_is_in_a_helper() {
    let findings = scan_fixture(
        r#"
fn fixture() {
    let root = TempDir::new().unwrap();
    start_server(root.path());
}
fn start_server(root: &Path) {
    UnixListener::bind(root.join("daemon.sock")).unwrap();
}
fn another_fixture() {
    let root = tempfile::tempdir().unwrap();
    tokio::net::UnixListener::bind(root.path().join("daemon.sock")).unwrap();
}
"#,
    );
    assert_eq!(findings.len(), 2, "unexpected findings: {findings:?}");
    assert!(findings
        .iter()
        .all(|finding| finding.rule.id() == "unchecked-socket-bind"));
}

#[test]
fn socket_bind_rule_preserves_checked_paths_and_reasoned_path_limit_probes() {
    assert!(scan_fixture(
        r#"
fn fixture() {
    let root = gwt_core::test_support::socket_tempdir();
    IpcListener::bind(gwt_core::test_support::checked_socket_path(&root.path().join("daemon.sock")));
}
fn long_path_probe() {
    // test-hygiene: allow-unchecked-socket-bind Verify rejection by the OS at its real limit.
    UnixListener::bind(&one_too_long);
}
"#,
    )
    .is_empty());
    assert!(
        scan_fixture("fn ordinary_fixture() { let root = TempDir::new().unwrap(); }").is_empty()
    );
}

#[test]
fn production_probe_deadline_is_reported_without_a_duration_literal() {
    let findings = scan_fixture(
        r#"
fn resolves_fake_runtime() {
    gwt_docker::detect::ResolvedContainerRuntime::resolve(binary).unwrap();
}
fn seconds_do_not_make_a_real_probe_deterministic() {
    let timeout = Duration::from_secs(30);
    ResolvedContainerRuntime::resolve(binary).unwrap();
}
"#,
    );
    assert_eq!(findings.len(), 2, "unexpected findings: {findings:?}");
    assert!(findings
        .iter()
        .all(|finding| finding.rule.id() == "production-probe-deadline"));
}

#[test]
fn production_probe_deadline_requires_a_reason_for_real_process_contracts() {
    let findings = scan_fixture(
        r#"
fn declared_process_contract() {
    // test-hygiene: allow-production-probe-deadline Verify the actual wrapper is probed once.
    ResolvedContainerRuntime::resolve(binary).unwrap();
}
fn missing_reason() {
    // test-hygiene: allow-production-probe-deadline
    ResolvedContainerRuntime::resolve(binary).unwrap();
}
"#,
    );
    assert_eq!(findings.len(), 1, "unexpected findings: {findings:?}");
    assert_eq!(findings[0].context, "missing_reason");
}

#[test]
fn production_probe_deadline_ignores_production_code_and_injected_probe_seams() {
    let findings = scan_source(
        "crates/demo/src/lib.rs",
        &Lexed::new(
            r#"
fn production() {
    ResolvedContainerRuntime::resolve(binary).unwrap();
}
#[cfg(test)]
mod tests {
    fn injected_probe() {
        ResolvedContainerRuntime::resolve_with_probe(binary, probe).unwrap();
        // ResolvedContainerRuntime::resolve(binary)
        let source = "ResolvedContainerRuntime::resolve(binary)";
    }
}
"#,
        ),
        SourceKind::CfgTestBlocksOnly,
    );
    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

#[test]
fn native_watcher_delivery_deadlines_are_reported_regardless_of_duration() {
    let findings = scan_fixture(
        r#"
async fn waits_for_native_delivery() {
    let mut watcher = start_watcher(root, config).unwrap();
    tokio::time::timeout(Duration::from_secs(30), watcher.recv_batch()).await.unwrap();
}

"#,
    );
    assert_eq!(
        findings.len(),
        1,
        "native delivery is not bounded by a clock"
    );
    assert_eq!(findings[0].rule.id(), "native-watcher-deadline");
    assert_eq!(findings[0].context, "waits_for_native_delivery");
}

#[test]
fn native_watcher_startup_and_declared_os_probes_are_allowed() {
    let findings = scan_fixture(
        r#"
async fn startup_only() {
    let watcher = start_watcher(root, config).unwrap();
    watcher.shutdown().await;
}
async fn explicit_os_probe() {
    // test-hygiene: allow-native-watcher-deadline Real OS integration probe.
    let mut watcher = start_watcher(root, config).unwrap();
    tokio::time::timeout(EVENT_TIMEOUT, watcher.recv_batch()).await.unwrap();
}
"#,
    );
    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}
#[test]
fn short_wall_clock_durations_are_reported_with_their_enclosing_function() {
    let findings = scan_fixture(
        r#"
#[test]
fn waits_too_briefly() {
    std::thread::sleep(Duration::from_millis(5));
}
"#,
    );

    assert_eq!(findings.len(), 1, "unexpected findings: {findings:?}");
    assert_eq!(findings[0].rule, Rule::ShortWallClock);
    assert_eq!(findings[0].context, "waits_too_briefly");
    assert_eq!(findings[0].line, 4);
}

#[test]
fn durations_at_or_above_the_threshold_are_accepted() {
    let findings = scan_fixture(
        r#"
fn waits_long_enough() {
    std::thread::sleep(Duration::from_millis(100));
    std::thread::sleep(std::time::Duration::from_secs(1));
    let _ = Duration::from_millis(1_500);
}
"#,
    );

    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

#[test]
fn sub_millisecond_constructors_are_reported_regardless_of_value() {
    let findings = scan_fixture(
        r#"
fn spins() {
    std::thread::sleep(Duration::from_micros(900));
    std::thread::sleep(Duration::from_nanos(1));
}
"#,
    );

    assert_eq!(findings.len(), 2, "unexpected findings: {findings:?}");
    assert!(findings.iter().all(|f| f.rule == Rule::ShortWallClock));
}

#[test]
fn non_literal_durations_are_not_guessed_at() {
    let findings = scan_fixture(
        r#"
fn uses_a_constant() {
    std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
}
"#,
    );

    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

#[test]
fn coverage_dependencies_find_deadlines_and_elapsed_verdicts() {
    let findings = hygiene::scan_time_dependencies(
        "crates/demo/tests/demo.rs",
        &Lexed::new(
            r#"
fn clock_based_verdicts() {
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(Instant::now() < deadline);
    assert!(deadline <= Instant::now());
    assert!((started.elapsed()).as_millis() < 500);
    assert!(LIMIT >= started.elapsed());
    let elapsed = started.elapsed();
    assert!(Duration::from_secs(1) > elapsed);
    assert!(Duration::from_secs(1) >= elapsed);
    receiver
        .recv_timeout(LIMIT).unwrap();
    tokio::time::timeout_at(
        deadline, work()).await.unwrap();
    wait_for_recorded_event_with_timeout(label, events, LIMIT, predicate);
}
"#,
        ),
        SourceKind::WholeFileIsTest,
    );
    assert_eq!(findings.len(), 10, "unexpected dependencies: {findings:?}");
    assert!(findings
        .iter()
        .all(|finding| finding.context == "clock_based_verdicts" && finding.line > 0));
}

#[test]
fn coverage_dependencies_require_a_local_reason_for_an_exception() {
    let findings = hygiene::scan_time_dependencies(
        "crates/demo/tests/demo.rs",
        &Lexed::new(
            r#"
fn classified() {
    // test-hygiene: allow-wall-clock-deadline Exercise the actual timeout contract.
    receiver.recv_timeout(LIMIT).unwrap();
    receiver.recv_timeout(OTHER_LIMIT).unwrap();
    // test-hygiene: allow-wall-clock-deadline
    timeout(LIMIT, work());
    // test-hygiene: allow-wall-clock-deadline-extra not the marker
    timeout_at(deadline, work());
    let text = "// test-hygiene: allow-wall-clock-deadline forged reason";
    wait_for_recorded_event_with_timeout(label, events, LIMIT, predicate);
    // test-hygiene: allow-wall-clock-deadline Exercise the actual expiry comparison.
    assert!(deadline <= Instant::now());
    // test-hygiene: allow-wall-clock-deadline
    assert!(LIMIT >= started.elapsed());
}
"#,
        ),
        SourceKind::WholeFileIsTest,
    );
    assert_eq!(findings.len(), 5, "unexpected dependencies: {findings:?}");
}

#[test]
fn coverage_elapsed_aliases_respect_binding_scope() {
    let findings = hygiene::scan_time_dependencies(
        "crates/demo/tests/demo.rs",
        &Lexed::new(
            r#"
fn before_declaration(elapsed: Duration) {
    assert!(LIMIT >= elapsed);
    let elapsed = started.elapsed();
    assert!(elapsed < LIMIT);
}
fn after_inner_block(elapsed: Duration) {
    {
        let elapsed = started.elapsed();
        assert!(elapsed < LIMIT);
    }
    assert!(elapsed < LIMIT);
}
fn shadowed() {
    let elapsed = started.elapsed();
    {
        let elapsed = elapsed < LIMIT;
        assert!(elapsed > false);
    }
    assert!(LIMIT >= elapsed);
    let elapsed = Duration::from_secs(1);
    assert!(elapsed < LIMIT);
}
fn assigned() {
    let mut elapsed = Duration::ZERO;
    elapsed = started.elapsed();
    assert!(elapsed < LIMIT);
}
fn conditional_shadow() {
    let elapsed = started.elapsed();
    if let elapsed = Duration::ZERO { assert!(elapsed < LIMIT); };
    assert!(elapsed < LIMIT);
}
fn conditional_clock(elapsed: Duration) {
    if let elapsed = started.elapsed() { assert!(elapsed < LIMIT); }
    assert!(elapsed < LIMIT);
}
fn outer() {
    let elapsed = started.elapsed();
    fn inner(mut elapsed: Duration, started: Instant) {
        { elapsed = started.elapsed(); }
        assert!(elapsed < LIMIT);
    }
    assert!(elapsed < LIMIT);
}
"#,
        ),
        SourceKind::WholeFileIsTest,
    );
    let locations: Vec<_> = findings
        .iter()
        .map(|finding| (finding.context.as_str(), finding.line))
        .collect();
    assert_eq!(
        locations,
        [
            ("before_declaration", 5),
            ("after_inner_block", 10),
            ("shadowed", 17),
            ("shadowed", 20),
            ("assigned", 27),
            ("conditional_shadow", 32),
            ("conditional_clock", 35),
            ("inner", 42),
            ("outer", 44)
        ],
        "unexpected dependencies: {findings:?}"
    );
}

#[test]
fn coverage_dependencies_ignore_production_literals_and_diagnostic_clock_reads() {
    let findings = hygiene::scan_time_dependencies(
        "crates/demo/src/lib.rs",
        &Lexed::new(
            r##"
fn production() {
    timeout(LIMIT, work());
    assert!(deadline <= Instant::now());
}
#[cfg(test)]
mod tests {
    fn diagnostic_only() {
        let started = Instant::now();
        let elapsed = started.elapsed();
        eprintln!("elapsed: {elapsed:?}");
        let source = r#"receiver.recv_timeout(LIMIT); Instant::now() + LIMIT"#;
        let bytes = br#"
            timeout(LIMIT, work());
        "#;
        let multiline = "
            timeout_at(deadline, work());
        ";
        // assert!(started.elapsed() < LIMIT);
        let ordinary_elapsed = 4;
        assert!(ordinary_elapsed < 5);
    }
}
"##,
        ),
        SourceKind::CfgTestBlocksOnly,
    );
    assert!(findings.is_empty(), "unexpected dependencies: {findings:?}");
}

#[test]
fn durations_inside_strings_and_comments_are_ignored() {
    let findings = scan_fixture(
        r##"
fn inspects_text() {
    // Duration::from_millis(1)
    let rendered = "Duration::from_millis(1)";
    let raw = r#"Duration::from_millis(2)"#;
    let _ = (rendered, raw);
    /* Duration::from_millis(3) */
}
"##,
    );

    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

#[test]
fn an_inline_allow_with_a_reason_silences_the_wall_clock_rule() {
    let above = scan_fixture(
        r#"
fn polls() {
    // test-hygiene: allow-short-duration polling interval, not an assertion deadline
    std::thread::sleep(Duration::from_millis(5));
}
"#,
    );
    assert!(above.is_empty(), "unexpected findings: {above:?}");

    let trailing = scan_fixture(
        r#"
fn polls() {
    std::thread::sleep(Duration::from_millis(5)); // test-hygiene: allow-short-duration polling interval
}
"#,
    );
    assert!(trailing.is_empty(), "unexpected findings: {trailing:?}");
}

#[test]
fn an_inline_allow_without_a_reason_does_not_silence_the_rule() {
    let findings = scan_fixture(
        r#"
fn polls() {
    // test-hygiene: allow-short-duration
    std::thread::sleep(Duration::from_millis(5));
}
"#,
    );

    assert_eq!(findings.len(), 1, "unexpected findings: {findings:?}");
}

#[test]
fn process_env_mutation_without_the_shared_lock_is_reported() {
    let findings = scan_fixture(
        r#"
#[test]
fn rewrites_path() {
    std::env::set_var("PATH", "/tmp");
    env::remove_var("HOME");
    std::env::set_current_dir("/tmp").unwrap();
}
"#,
    );

    assert_eq!(findings.len(), 3, "unexpected findings: {findings:?}");
    assert!(findings.iter().all(|f| f.rule == Rule::UnlockedProcessEnv));
    assert!(findings.iter().all(|f| f.context == "rewrites_path"));
}

#[test]
fn process_env_mutation_under_a_shared_lock_is_accepted() {
    let guarded = scan_fixture(
        r#"
#[test]
fn rewrites_path() {
    let _guard = env_test_lock().lock().unwrap();
    std::env::set_var("PATH", "/tmp");
}
"#,
    );
    assert!(guarded.is_empty(), "unexpected findings: {guarded:?}");

    let scoped = scan_fixture(
        r#"
#[test]
fn rewrites_path() {
    let _guard = gwt_core::test_support::env_lock().lock().unwrap();
    std::env::remove_var("HOME");
}
"#,
    );
    assert!(scoped.is_empty(), "unexpected findings: {scoped:?}");
}

#[test]
fn the_env_lock_must_be_held_by_the_same_function() {
    let findings = scan_fixture(
        r#"
fn helper() {
    let _guard = env_test_lock().lock().unwrap();
}

#[test]
fn rewrites_path() {
    helper();
    std::env::set_var("PATH", "/tmp");
}
"#,
    );

    assert_eq!(findings.len(), 1, "unexpected findings: {findings:?}");
    assert_eq!(findings[0].context, "rewrites_path");
}

#[test]
fn an_inline_allow_with_a_reason_silences_the_env_rule() {
    let findings = scan_fixture(
        r#"
#[test]
fn rewrites_path() {
    // test-hygiene: allow-unlocked-env this binary runs a single test
    std::env::set_var("PATH", "/tmp");
}
"#,
    );

    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

// ---------------------------------------------------------------------------
// SPEC #4072 (FR-004/005, AC-5, AC-8): tests must not write process env at
// all, locked or not. Pin a value with gwt_core::test_support::ScopedEnvOverride
// and read it through gwt_core::env, or pass it to a child with Command::env.
// ---------------------------------------------------------------------------

#[test]
fn process_env_writes_are_reported_even_under_the_shared_lock() {
    let findings = scan_fixture_for(
        Rule::ProcessEnvWrite,
        r#"
#[test]
fn rewrites_env() {
    let _guard = env_lock().lock().unwrap();
    std::env::set_var("X", "1");
    env::remove_var("HOME");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _path = gwt_core::test_support::ScopedEnvVar::unset(
        "PATH",
    );
    std::env::
        set_var("Y", "2");
    let _split = ScopedEnvVar
        ::set("Z", "3");
}
"#,
    );

    assert_eq!(
        findings.iter().map(|f| f.line).collect::<Vec<_>>(),
        vec![5, 6, 7, 8, 11, 13],
        "unexpected findings: {findings:?}"
    );
    assert!(findings.iter().all(|f| f.context == "rewrites_env"));
}

#[test]
fn thread_local_overrides_and_child_env_are_not_process_env_writes() {
    let findings = scan_fixture_for(
        Rule::ProcessEnvWrite,
        r#"
#[test]
fn isolates() {
    let _home = ScopedGwtHome::set(temp.path());
    let _x = ScopedEnvOverride::set("X", "1");
    let _bin = ScopedHookBin::set("/tmp/gwtd");
    Command::new("gwtd").env("PATH", "/tmp").env_remove("HOME");
    let _read = std::env::var("X");
}
"#,
    );

    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

#[test]
fn a_process_env_exception_needs_an_issue_number_and_a_reason() {
    let declared = scan_fixture_for(
        Rule::ProcessEnvWrite,
        r#"
#[test]
fn probes_the_real_process_env() {
    // test-hygiene: allow-process-env #4072 exercises std::env itself
    std::env::set_var("X", "1");
}
"#,
    );
    assert!(declared.is_empty(), "unexpected findings: {declared:?}");

    let in_a_string = scan_fixture_for(
        Rule::ProcessEnvWrite,
        r#"
#[test]
fn smuggles_the_marker() {
    let _note = "test-hygiene: allow-process-env #4072 not a comment";
    std::env::set_var("X", "1");
}
"#,
    );
    assert_eq!(
        in_a_string.len(),
        1,
        "a marker in a string is not a declaration"
    );

    for marker in [
        "// test-hygiene: allow-process-env",
        "// test-hygiene: allow-process-env exercises std::env itself",
        "// test-hygiene: allow-process-env #4072",
    ] {
        let undeclared = scan_fixture_for(
            Rule::ProcessEnvWrite,
            &format!(
                "#[test]\nfn probe() {{\n    {marker}\n    std::env::set_var(\"X\", \"1\");\n}}\n"
            ),
        );
        assert_eq!(undeclared.len(), 1, "`{marker}` must not silence the gate");
    }
}

// ---------------------------------------------------------------------------
// SPEC #4072 AC-3: production reads the user home only through the seam, so
// a test's thread-local ScopedGwtHome pin is what every reader observes.
// ---------------------------------------------------------------------------

/// The seam itself: the one place allowed to consult the process env.
const HOME_SEAM: &str = "crates/gwt-config/src/home.rs";

/// This file quotes the reads it looks for.
const THIS_FILE: &str = "crates/gwt-core/tests/test_hygiene_test.rs";

fn production_home_read_failure(scan: &WorkspaceScan) -> Option<String> {
    (!scan.production_home_reads.is_empty()).then(|| {
        format!(
            "production code reads the user home past the seam, so a test's \
             ScopedGwtHome pin is invisible to it (SPEC #4072 AC-3). Read \
             `gwt_core::env::var_os(\"HOME\")` or call `gwt_core::paths::home_dir()` \
             instead of std::env / dirs::home_dir. A read of the process env itself \
             declares `// home-seam: allow <reason>`:\n{}",
            scan.production_home_reads.join("\n")
        )
    })
}

#[test]
fn production_home_reads_skip_tests_comments_and_the_seam_readers() {
    let reads = hygiene::production_home_reads(&Lexed::new(
        r#"
pub fn direct() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")).map(PathBuf::from)
}
pub fn fallback() -> Option<PathBuf> { dirs::home_dir() }
pub fn through_the_seam() -> Option<PathBuf> {
    // dirs::home_dir() and std::env::var("HOME") are only mentioned here.
    gwt_core::env::var_os("HOME").map(PathBuf::from).or_else(gwt_core::paths::home_dir)
}
#[cfg(test)]
mod tests {
    fn reads_the_real_home() { let _ = dirs::home_dir(); }
}
"#,
    ));
    let lines: Vec<usize> = reads.iter().map(|(line, _)| *line).collect();
    assert_eq!(lines, vec![3, 5], "unexpected reads: {reads:?}");

    // A helper that forwards its key to std::env hides the literal from the
    // direct pattern, so a file that names HOME reports its dynamic reads too.
    let indirect = hygiene::production_home_reads(&Lexed::new(
        r#"
fn home() -> Option<PathBuf> { env_path("HOME") }
fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from)
}
fn through_the_seam(key: &str) -> Option<OsString> { gwt_core::env::var_os(key) }
"#,
    ));
    let lines: Vec<usize> = indirect.iter().map(|(line, _)| *line).collect();
    assert_eq!(lines, vec![4], "unexpected reads: {indirect:?}");
    let declared = hygiene::production_home_reads(&Lexed::new(
        r#"
const KEY: &str = "HOME";
fn save(key: &str) -> Option<OsString> {
    // home-seam: allow this guard restores the process env itself
    std::env::var_os(key)
}
fn bare(key: &str) -> Option<OsString> {
    // home-seam: allow
    std::env::var_os(key)
}
"#,
    ));
    let lines: Vec<usize> = declared.iter().map(|(line, _)| *line).collect();
    assert_eq!(lines, vec![9], "a marker needs a reason: {declared:?}");
    let unrelated = hygiene::production_home_reads(&Lexed::new(
        "fn dir(key: &str) -> Option<OsString> { std::env::var_os(key) }\n",
    ));
    assert!(
        unrelated.is_empty(),
        "a file that never names HOME is not a home reader: {unrelated:?}"
    );
}

// ---------------------------------------------------------------------------
// design-phase-agent FR-013: docs/design-catalog.md DC-2. The domain crates
// read the environment through `gwt_core::env`, which a test can pin.
// ---------------------------------------------------------------------------

const DOMAIN_CRATES: [&str; 4] = [
    "crates/gwt-core/src/",
    "crates/gwt-decisions/src/",
    "crates/gwt-lanes/src/",
    "crates/gwt-records/src/",
];

/// `Ok` when the reads are exactly the ones `domain_env_baseline.txt` lists.
/// The list only shrinks: a file reads no more than it did, and a line whose
/// reads are gone is removed.
fn check_domain_env_reads(
    baseline: &str,
    reads: &BTreeMap<String, usize>,
) -> Result<(), Vec<String>> {
    let listed: BTreeMap<String, usize> = baseline
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (file, count) = line.split_once('|').expect("<file>|<number of reads>");
            (file.to_string(), count.parse().expect("number of reads"))
        })
        .collect();
    let mut problems = Vec::new();
    for (file, &count) in reads {
        let allowed = listed.get(file).copied().unwrap_or_default();
        if count > allowed {
            problems.push(format!(
                "{file} reads the process env {count} times, {allowed} allowed. Read \
                 `gwt_core::env`, or take the value as an argument"
            ));
        }
    }
    for (file, &allowed) in &listed {
        let count = reads.get(file).copied().unwrap_or_default();
        if count < allowed {
            problems.push(format!(
                "{file} reads the process env {count} times and {allowed} are listed: \
                 lower the number, or remove the line"
            ));
        }
    }
    problems.is_empty().then_some(()).ok_or(problems)
}

#[test]
fn a_domain_env_read_is_counted_and_its_list_only_shrinks() {
    let reads = hygiene::production_env_reads(&Lexed::new(
        r#"
fn direct() { let _ = std::env::var("A"); std::env::vars().count(); }
fn as_a_value() { ["A"].into_iter().filter_map(std::env::var_os); }
// std::env::var in a comment
fn seam() { let _ = gwt_config::env::var("A"); let _ = std::env::temp_dir(); }
#[cfg(test)]
mod tests { fn t() { let _ = std::env::var("A"); } }
"#,
    ));
    assert_eq!(reads, 3);
    let found = |count| BTreeMap::from([("a.rs".to_string(), count)]);
    assert_eq!(check_domain_env_reads("# why\na.rs|2\n", &found(2)), Ok(()));
    for (baseline, count) in [("a.rs|2", 3), ("a.rs|2", 1), ("", 1), ("a.rs|1\nb.rs|1", 1)] {
        assert_eq!(
            check_domain_env_reads(baseline, &found(count))
                .unwrap_err()
                .len(),
            1,
            "{baseline} with {count}"
        );
    }
}

/// Issue #8954: a fixture that builds its path from the process HOME writes into
/// the developer's real home, even while the test pins another one.
fn test_home_read_failure(scan: &WorkspaceScan) -> Option<String> {
    (!scan.test_home_reads.is_empty()).then(|| {
        format!(
            "a test reads HOME / USERPROFILE from the process env, which its \
             ScopedGwtHome pin does not change. Use `gwt_core::paths::gwt_home()` or \
             the fixture's own TempDir. A read that writes nothing declares \
             `// home-seam: allow <reason>`:\n{}",
            scan.test_home_reads.join("\n")
        )
    })
}

#[test]
fn test_home_reads_cover_test_code_only() {
    let text = r#"
fn production() { let _ = std::env::var_os("HOME"); }
#[cfg(test)]
mod tests {
    fn fixture() { let _ = std::env::var_os("HOME"); }
    // home-seam: allow only compares the value
    fn declared() { let _ = std::env::var("HOME"); }
    fn through_the_seam() { let _ = gwt_core::env::var_os("HOME"); }
}
"#;
    let lines = |kind| -> Vec<usize> {
        hygiene::test_home_reads(&Lexed::new(text), kind)
            .iter()
            .map(|(line, _)| *line)
            .collect()
    };
    assert_eq!(lines(SourceKind::CfgTestBlocksOnly), vec![5]);
    assert_eq!(lines(SourceKind::WholeFileIsTest), vec![2, 5]);
}

#[test]
fn only_cfg_test_blocks_are_scanned_in_crate_sources() {
    let text = r#"
pub fn production() {
    std::thread::sleep(Duration::from_millis(5));
}

#[cfg(test)]
mod tests {
    #[test]
    fn in_a_test() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn more_production() {
    std::env::set_var("PATH", "/tmp");
}
"#;

    let findings = scan_source(
        "crates/demo/src/lib.rs",
        &Lexed::new(text),
        SourceKind::CfgTestBlocksOnly,
    );
    assert_eq!(findings.len(), 1, "unexpected findings: {findings:?}");
    assert_eq!(findings[0].context, "in_a_test");
}

#[test]
fn a_cfg_test_function_inside_an_impl_block_is_scanned() {
    let text = r#"
impl Fixture {
    #[cfg(test)]
    fn probe(&self) {
        std::thread::sleep(Duration::from_millis(5));
    }

    fn ship(&self) {
        std::thread::sleep(Duration::from_millis(5));
    }
}
"#;

    let findings = scan_source(
        "crates/demo/src/lib.rs",
        &Lexed::new(text),
        SourceKind::CfgTestBlocksOnly,
    );
    assert_eq!(findings.len(), 1, "unexpected findings: {findings:?}");
    assert_eq!(findings[0].context, "probe");
}

// ---------------------------------------------------------------------------
// T-020 / AC-1 and T-040 / AC-3: the workspace gates.
// ---------------------------------------------------------------------------

/// Every workspace gate, on one scan. A failing gate does not hide the others:
/// all of them report in one run.
#[test]
fn workspace_sources_pass_every_hygiene_gate() {
    let scan = scan_workspace();
    // SPEC #4072 FR-005: list the declared exceptions so they stay visible in
    // CI output.
    for exception in &scan.process_env_exceptions {
        println!("process-env exception: {exception}");
    }

    let baseline = read_baseline();
    let mut failures: Vec<String> = Rule::ALL
        .into_iter()
        .filter_map(|rule| new_violation_failure(&scan, &baseline, rule))
        .collect();
    failures.extend(stale_baseline_failure(&scan, &baseline));
    failures.extend(time_dependency_failure(&scan));
    failures.extend(production_home_read_failure(&scan));
    failures.extend(test_home_read_failure(&scan));
    failures.extend(
        check_domain_env_reads(include_str!("domain_env_baseline.txt"), &scan.domain_env_reads)
            .err()
            .map(|problems| {
                format!(
                    "domain crates past the env boundary (docs/design-catalog.md DC-2):\n{}",
                    problems.join("\n")
                )
            }),
    );

    assert!(
        failures.is_empty(),
        "{} hygiene gate(s) failed.\n\n{}\n",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Every gate has to be able to fail, or the merged test proves nothing.
#[test]
fn every_workspace_gate_reports_its_own_violation() {
    let baseline = BTreeSet::new();
    for rule in Rule::ALL {
        let scan = WorkspaceScan {
            findings: vec![hygiene::Finding {
                rule,
                file: "crates/demo/tests/demo.rs".to_string(),
                line: 7,
                context: "demo".to_string(),
                snippet: "offending();".to_string(),
            }],
            ..Default::default()
        };
        let failure = new_violation_failure(&scan, &baseline, rule).expect("a new violation");
        assert!(failure.contains("crates/demo/tests/demo.rs:7 in `demo`"));
        assert!(failure.contains(rule.id()));
        let listed = BTreeSet::from([scan.findings[0].baseline_key()]);
        assert_eq!(new_violation_failure(&scan, &listed, rule), None);
        assert_eq!(stale_baseline_failure(&scan, &listed), None);
    }

    let empty = WorkspaceScan::default();
    let stale = BTreeSet::from(["short-wall-clock|gone.rs|gone".to_string()]);
    assert!(stale_baseline_failure(&empty, &stale).is_some());
    let waits = WorkspaceScan {
        time_dependencies: hygiene::scan_time_dependencies(
            "crates/demo/tests/demo.rs",
            &Lexed::new("fn demo() { receiver.recv_timeout(LIMIT); }"),
            SourceKind::WholeFileIsTest,
        ),
        ..Default::default()
    };
    assert!(time_dependency_failure(&waits)
        .is_some_and(|text| text.contains("crates/demo/tests/demo.rs|demo|")));

    let reads = WorkspaceScan {
        production_home_reads: vec!["src/a.rs:1: production".to_string()],
        test_home_reads: vec!["tests/b.rs:2: test".to_string()],
        ..Default::default()
    };
    assert!(production_home_read_failure(&reads).is_some_and(|text| text.contains("src/a.rs:1")));
    assert!(test_home_read_failure(&reads).is_some_and(|text| text.contains("tests/b.rs:2")));
}

fn new_violation_failure(
    scan: &WorkspaceScan,
    baseline: &BTreeSet<String>,
    rule: Rule,
) -> Option<String> {
    let mut offenders: Vec<String> = scan
        .findings
        .iter()
        .filter(|finding| finding.rule == rule)
        .filter(|finding| !baseline.contains(&finding.baseline_key()))
        .map(|finding| {
            format!(
                "  {}:{} in `{}`\n      {}\n      baseline key: {}",
                finding.file,
                finding.line,
                finding.context,
                finding.snippet,
                finding.baseline_key()
            )
        })
        .collect();
    offenders.sort();
    offenders.dedup();

    (!offenders.is_empty()).then(|| {
        format!(
            "{} new {} violation(s).\n\n{}\n\n{}",
            offenders.len(),
            rule.id(),
            offenders.join("\n"),
            rule.remedy()
        )
    })
}

fn time_dependency_inventory(findings: &[hygiene::TimeDependency]) -> BTreeSet<String> {
    let mut counts = BTreeMap::new();
    for finding in findings {
        let key = format!("{}|{}|{}", finding.file, finding.context, finding.signature);
        *counts.entry(key).or_insert(0_usize) += 1;
    }
    counts
        .into_iter()
        .map(|(key, count)| format!("{key}|{count}"))
        .collect()
}

fn recorded_time_dependencies() -> BTreeSet<String> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/coverage_time_dependencies.txt");
    let text = fs::read_to_string(path).expect("read coverage time dependency inventory");
    let entries: Vec<_> = text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    for entry in &entries {
        let (identity, count) = entry.rsplit_once('|').expect("inventory count");
        let fields: Vec<_> = identity.splitn(3, '|').collect();
        assert!(
            fields.len() == 3
                && fields.iter().all(|field| !field.is_empty())
                && count.parse::<usize>().is_ok_and(|count| count > 0),
            "inventory row must be <file>|<context>|<normalized statement>|<count>: {entry}"
        );
    }
    let recorded: BTreeSet<_> = entries.iter().map(|entry| (*entry).to_string()).collect();
    assert_eq!(entries.len(), recorded.len(), "duplicate inventory rows");
    assert!(
        entries.windows(2).all(|pair| pair[0] < pair[1]),
        "coverage time dependency inventory must stay sorted"
    );
    recorded
}

fn time_dependency_failure(scan: &WorkspaceScan) -> Option<String> {
    let actual = time_dependency_inventory(&scan.time_dependencies);
    let recorded = recorded_time_dependencies();
    let new: Vec<_> = actual.difference(&recorded).cloned().collect();
    let stale: Vec<_> = recorded.difference(&actual).cloned().collect();
    (!new.is_empty() || !stale.is_empty()).then(|| {
        format!(
            "Unclassified coverage time dependencies (use an event/clock seam, or a local \
             // test-hygiene: allow-wall-clock-deadline <reason> for a necessary contract):\n{}\n\n\
             Stale migration-debt rows (remove or reduce them):\n{}\n\n\
             The inventory is existing debt, not a new-exception approval path.",
            new.join("\n"),
            stale.join("\n")
        )
    })
}

#[test]
fn coverage_inventory_rejects_a_new_deadline_in_each_regression_test() {
    let root = workspace_root();
    let recorded = recorded_time_dependencies();
    for (file, name) in [
        (
            "crates/gwt/src/app_runtime/tests.rs",
            "owner_monitor_fixture_with_prefs",
        ),
        (
            "crates/gwt/src/app_runtime/tests/pm_context_tests.rs",
            "pm_crash_with_unreadable_registration_preserves_durable_state",
        ),
        (
            "crates/gwt/src/app_runtime/tests/issue_monitor_claim_tests.rs",
            "issue_5642_consumed_delivery_ack_replay_preserves_the_exact_live_pane",
        ),
        (
            "crates/gwt/src/app_runtime/tests/monitor_feedback_tests.rs",
            "assert_issue5596_unsubmitted_answer_packet_retries",
        ),
        (
            "crates/gwt/src/app_runtime/tests/execution_readiness_tests.rs",
            "assert_fresh_monitor_startup_failures_stop",
        ),
        (
            "crates/gwt/src/app_runtime/tests/execution_readiness_tests.rs",
            "issue_monitor_scan_reconciles_activated_launch_but_preserves_unready_candidate",
        ),
        (
            "crates/gwt/src/app_runtime/tests/pane_control_tests.rs",
            "agent_pane_close_bypasses_a_contended_pane_lock",
        ),
        (
            "crates/gwt/src/app_runtime/tests/frontend_launch_tests.rs",
            "manual_successor_sync_spawn_failure_retains_exact_recovery_for_retry",
        ),
        (
            "crates/gwt/src/app_runtime/tests/frontend_launch_tests.rs",
            "manual_successor_async_failure_after_prepare_replays_the_exact_operation",
        ),
        (
            "crates/gwt/tests/perf_regression_test.rs",
            "session_census_with_six_thousand_dead_namespaces_stays_within_read_budget",
        ),
    ] {
        let mut text = fs::read_to_string(root.join(file)).expect("read regression test");
        let start = text
            .find(&format!("fn {name}("))
            .expect("regression function");
        let body = start + text[start..].find('{').expect("function body") + 1;
        text.insert_str(
            body,
            "\nlet reintroduced_deadline = Instant::now() + Duration::from_secs(1);\n",
        );
        let actual = time_dependency_inventory(&hygiene::scan_time_dependencies(
            file,
            &Lexed::new(&text),
            SourceKind::WholeFileIsTest,
        ));
        assert!(
            actual
                .difference(&recorded)
                .any(|key| key.contains(&format!("|{name}|"))),
            "the inventory must reject a new deadline in {file}::{name}"
        );
    }
}

#[test]
fn coverage_inventory_counts_additions_inside_an_existing_statement_context() {
    let source = "fn old_test() { receiver.recv_timeout(LIMIT); }";
    let before = time_dependency_inventory(&hygiene::scan_time_dependencies(
        "demo.rs",
        &Lexed::new(source),
        SourceKind::WholeFileIsTest,
    ));
    let after = time_dependency_inventory(&hygiene::scan_time_dependencies(
        "demo.rs",
        &Lexed::new(&source.replace(" }", " receiver.recv_timeout(LIMIT); }")),
        SourceKind::WholeFileIsTest,
    ));
    assert_eq!(before.len(), 1);
    assert_eq!(after.len(), 1);
    assert_ne!(
        before, after,
        "an existing context cannot allow another wait"
    );
}

fn stale_baseline_failure(scan: &WorkspaceScan, baseline: &BTreeSet<String>) -> Option<String> {
    let live: BTreeSet<String> = scan
        .findings
        .iter()
        .map(hygiene::Finding::baseline_key)
        .collect();

    let stale: Vec<String> = baseline
        .difference(&live)
        .map(|entry| format!("  {entry}"))
        .collect();
    (!stale.is_empty()).then(|| {
        format!(
            "{} baseline entr(ies) no longer match a violation. Delete these lines from \
             crates/gwt-core/tests/test_hygiene_baseline.txt or process_env_baseline.txt:\n{}",
            stale.len(),
            stale.join("\n")
        )
    })
}

#[test]
fn the_baseline_is_well_formed_and_sorted() {
    for path in [baseline_path(), process_env_baseline_path()] {
        assert_ledger_is_well_formed_and_sorted(&path);
    }
}

fn assert_ledger_is_well_formed_and_sorted(path: &Path) {
    let text = fs::read_to_string(path).expect("read test hygiene baseline");
    let entries: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();

    for entry in &entries {
        let fields: Vec<&str> = entry.split('|').collect();
        assert_eq!(
            fields.len(),
            3,
            "baseline entry must be `<rule>|<file>|<context>`: {entry}"
        );
        let rule = Rule::from_id(fields[0]);
        assert!(rule.is_some(), "unknown rule id in baseline entry: {entry}");
        assert_eq!(
            baseline_path_for(rule.unwrap()),
            path,
            "baseline entry is in the wrong ledger: {entry}"
        );
        assert!(
            !fields[1].is_empty() && !fields[2].is_empty(),
            "baseline entry has an empty field: {entry}"
        );
    }

    let mut sorted = entries.clone();
    sorted.sort_unstable();
    assert_eq!(
        entries, sorted,
        "the baseline must stay sorted so concurrent edits do not collide"
    );

    let unique: BTreeSet<&&str> = entries.iter().collect();
    assert_eq!(
        unique.len(),
        entries.len(),
        "the baseline has duplicate rows"
    );
}

/// Maintenance helper. Rewrites the baseline from the current tree:
///
/// ```text
/// cargo test -p gwt-core --test test_hygiene_test -- --ignored regenerate_the_baseline
/// ```
///
/// Use it when a bulk cleanup lands; a single fix is a one-line deletion and
/// does not need it. Regenerating never hides a new violation from review —
/// the added rows show up in the diff.
#[test]
#[ignore = "maintenance helper: rewrites test_hygiene_baseline.txt"]
fn regenerate_the_baseline() {
    let findings = scan_workspace().findings;
    for (path, header, process_env) in [
        (baseline_path(), BASELINE_HEADER, false),
        (
            process_env_baseline_path(),
            PROCESS_ENV_BASELINE_HEADER,
            true,
        ),
    ] {
        let keys: BTreeSet<String> = findings
            .iter()
            .filter(|finding| (finding.rule == Rule::ProcessEnvWrite) == process_env)
            .map(hygiene::Finding::baseline_key)
            .collect();

        let mut text = String::from(header);
        for key in &keys {
            text.push_str(key);
            text.push('\n');
        }
        fs::write(&path, text).expect("write test hygiene baseline");
        eprintln!("wrote {} entr(ies) to {}", keys.len(), path.display());
    }
}

const PROCESS_ENV_BASELINE_HEADER: &str = "\
# Grandfathered process-env writes in test code (SPEC #4072, rule process-env-write).
#
# Format: process-env-write|<file>|<context>
#
# This list only shrinks. Do not append to it: pin the value for the current
# thread with gwt_core::test_support::ScopedEnvOverride (HOME: ScopedGwtHome)
# and read it through gwt_core::env, or pass it to a child with Command::env.
# A genuine exception is declared inline with its Issue and reason:
# `// test-hygiene: allow-process-env #<issue> <reason>`.
#
# Once a listed context stops writing process env, delete its row or the gate
# fails. Regenerate after a bulk migration with:
# cargo test -p gwt-core --test test_hygiene_test -- --ignored regenerate_the_baseline
";

const BASELINE_HEADER: &str = "\
# Grandfathered test-hygiene violations (SPEC #4551).
#
# Format: <rule>|<file>|<context>
#
# This list only shrinks. Do not append to it: fix the violation, or declare
# the exception inline with a reason on the offending line
# (`// test-hygiene: allow-short-duration <reason>` /
# `// test-hygiene: allow-unlocked-env <reason>`).
#
# Entries are keyed by enclosing function rather than by line number, so
# unrelated edits above a violation do not churn this file. Once a listed
# context stops violating, its row must be deleted or the gate fails.
";

// ---------------------------------------------------------------------------
// The scanner.
// ---------------------------------------------------------------------------

mod hygiene {
    use super::{Path, PathBuf};
    use regex::Regex;
    use std::sync::OnceLock;

    /// Longest scheduling hiccup we are willing to call "noise" on a
    /// saturated CI runner. Anything shorter cannot carry an assertion.
    const SHORT_DURATION_THRESHOLD_MS: u64 = 100;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Rule {
        ShortWallClock,
        UnlockedProcessEnv,
        NativeWatcherDeadline,
        ProductionProbeDeadline,
        UncheckedSocketBind,
        ProcessEnvWrite,
    }

    impl Rule {
        pub const ALL: [Rule; 6] = [
            Rule::ShortWallClock,
            Rule::UnlockedProcessEnv,
            Rule::NativeWatcherDeadline,
            Rule::ProductionProbeDeadline,
            Rule::UncheckedSocketBind,
            Rule::ProcessEnvWrite,
        ];

        pub fn id(self) -> &'static str {
            match self {
                Rule::ShortWallClock => "short-wall-clock",
                Rule::UnlockedProcessEnv => "unlocked-process-env",
                Rule::NativeWatcherDeadline => "native-watcher-deadline",
                Rule::ProductionProbeDeadline => "production-probe-deadline",
                Rule::UncheckedSocketBind => "unchecked-socket-bind",
                Rule::ProcessEnvWrite => "process-env-write",
            }
        }

        pub fn from_id(id: &str) -> Option<Self> {
            match id {
                "short-wall-clock" => Some(Rule::ShortWallClock),
                "unlocked-process-env" => Some(Rule::UnlockedProcessEnv),
                "native-watcher-deadline" => Some(Rule::NativeWatcherDeadline),
                "production-probe-deadline" => Some(Rule::ProductionProbeDeadline),
                "unchecked-socket-bind" => Some(Rule::UncheckedSocketBind),
                "process-env-write" => Some(Rule::ProcessEnvWrite),
                _ => None,
            }
        }

        fn allow_marker(self) -> &'static str {
            match self {
                Rule::ShortWallClock => "test-hygiene: allow-short-duration",
                Rule::UnlockedProcessEnv => "test-hygiene: allow-unlocked-env",
                Rule::NativeWatcherDeadline => "test-hygiene: allow-native-watcher-deadline",
                Rule::ProductionProbeDeadline => "test-hygiene: allow-production-probe-deadline",
                Rule::UncheckedSocketBind => "test-hygiene: allow-unchecked-socket-bind",
                Rule::ProcessEnvWrite => "test-hygiene: allow-process-env",
            }
        }

        pub fn remedy(self) -> &'static str {
            match self {
                Rule::ShortWallClock => concat!(
                    "A sub-100ms Duration cannot order anything on a loaded runner.\n",
                    "Express the deadline instead of waiting for it: have the fake\n",
                    "transport observe the deadline elapse, or raise the value past\n",
                    "100ms when it is only a bound. If the value is genuinely not an\n",
                    "assertion premise (a polling interval, a synthetic Instant offset),\n",
                    "declare it on the line or the line above:\n",
                    "    // test-hygiene: allow-short-duration <reason>"
                ),
                Rule::UnlockedProcessEnv => concat!(
                    "env vars and the current directory are process-global; mutating\n",
                    "them without the shared lock stomps on sibling tests in the same\n",
                    "binary. Take the lock first:\n",
                    "    let _guard = gwt_core::test_support::env_lock().lock().unwrap();\n",
                    "or scope the change with gwt_core::test_support::ScopedEnvVar.\n",
                    "If the mutation genuinely cannot race, declare it:\n",
                    "    // test-hygiene: allow-unlocked-env <reason>"
                ),
                Rule::NativeWatcherDeadline => concat!(
                    "Native filesystem delivery has no deterministic wall-clock bound.\n",
                    "Test the subscription/delivery contract without waiting for the OS.\n",
                    "A retained real-OS integration probe requires an explicit reason:\n",
                    "    // test-hygiene: allow-native-watcher-deadline <reason>"
                ),
                Rule::ProductionProbeDeadline => concat!(
                    "ResolvedContainerRuntime::resolve starts a real process under a\n",
                    "production wall-clock deadline, even with no Duration in the test.\n",
                    "Inject the probe result for pure contracts. If executing the real\n",
                    "wrapper is essential to this test, declare why:\n",
                    "    // test-hygiene: allow-production-probe-deadline <reason>"
                ),
                Rule::UncheckedSocketBind => concat!(
                    "Socket fixtures must use test_support::socket_tempdir() and bind\n",
                    "through test_support::checked_socket_path(&path), so nested TMPDIR\n",
                    "cannot silently break macOS/BSD. A test of the OS path boundary\n",
                    "itself may declare // test-hygiene: allow-unchecked-socket-bind <reason>"
                ),
                Rule::ProcessEnvWrite => concat!(
                    "Tests must not write the process environment, even under env_lock:\n",
                    "production readers do not take the lock, so a sibling test reads\n",
                    "the value mid-flight (SPEC #4072). Pin it for this thread instead:\n",
                    "    let _x = gwt_core::test_support::ScopedEnvOverride::set(\"X\", v);\n",
                    "and read it in production through gwt_core::env::var / var_os\n",
                    "(HOME: ScopedGwtHome). Pass values to a child with Command::env.\n",
                    "If the process env itself is the subject, declare it with an Issue:\n",
                    "    // test-hygiene: allow-process-env #<issue> <reason>\n",
                    "Existing sites are grandfathered in process_env_baseline.txt."
                ),
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SourceKind {
        /// Everything in the file is test code (`crates/*/tests/**`).
        WholeFileIsTest,
        /// Only `#[cfg(test)]` items are test code (`crates/*/src/**`).
        CfgTestBlocksOnly,
    }

    #[derive(Debug, Clone)]
    pub struct Finding {
        pub rule: Rule,
        pub file: String,
        pub line: usize,
        pub context: String,
        pub snippet: String,
    }

    impl Finding {
        pub fn baseline_key(&self) -> String {
            format!("{}|{}|{}", self.rule.id(), self.file, self.context)
        }
    }

    #[derive(Debug, Clone)]
    pub struct Source {
        pub relative_path: String,
        pub kind: SourceKind,
    }

    #[derive(Debug)]
    pub struct TimeDependency {
        pub file: String,
        pub line: usize,
        pub context: String,
        pub signature: String,
    }

    /// One source, lexed once for every gate that reads it.
    pub struct Lexed<'a> {
        raw: Vec<&'a str>,
        code: Vec<String>,
        /// Where a line comment starts, per line.
        comments: Vec<Option<usize>>,
        depths: Vec<BraceDepth>,
    }

    impl<'a> Lexed<'a> {
        pub fn new(text: &'a str) -> Self {
            let raw: Vec<_> = text.lines().collect();
            let (code, comments): (Vec<_>, Vec<_>) = lex_source(&raw).into_iter().unzip();
            let depths = brace_depths(&code);
            Self {
                raw,
                code,
                comments,
                depths,
            }
        }

        /// The line without its line comment; string literals stay.
        fn uncommented(&self, index: usize) -> &'a str {
            let line = self.raw[index];
            &line[..self.comments[index].unwrap_or(line.len())]
        }
    }

    pub fn scan_time_dependencies(
        file: &str,
        source: &Lexed,
        kind: SourceKind,
    ) -> Vec<TimeDependency> {
        let Lexed {
            raw,
            code,
            comments,
            depths,
        } = source;
        let functions = function_ranges(code, depths);
        let scannable = scannable_lines(code, depths, kind);
        let test_code = code
            .iter()
            .zip(&scannable)
            .map(|(line, scan)| if *scan { line.as_str() } else { "" })
            .collect::<Vec<_>>()
            .join("\n");
        let line_offsets: Vec<_> = std::iter::once(0)
            .chain(test_code.match_indices('\n').map(|(offset, _)| offset + 1))
            .collect();
        let line_at = |offset| line_offsets.partition_point(|start| *start <= offset) - 1;
        let mut anchors = std::collections::BTreeSet::new();
        for found in time_call_regex().find_iter(&test_code) {
            // A declaration is not an invocation of a deadline helper.
            if !test_code[..found.start()].trim_end().ends_with("fn") {
                anchors.insert(found.start());
            }
        }
        for found in instant_now_regex().find_iter(&test_code) {
            if clock_is_verdict(&test_code, found.start(), found.end(), true) {
                anchors.insert(found.start());
            }
        }
        for found in elapsed_regex().find_iter(&test_code) {
            let prefix = &test_code[..found.start()];
            let start = prefix
                .trim_end()
                .rfind(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .map_or(0, |at| at + 1);
            if clock_is_verdict(&test_code, start, found.end(), false) {
                anchors.insert(found.start());
            }
        }
        // Follow only the obvious local `elapsed = start.elapsed()` shape.
        // Imports/aliases, arbitrary data flow and indirect helper calls are
        // intentionally outside this lexical inventory's contract.
        let function_at =
            |at| enclosing_function(&functions, line_at(at)).map(|function| function.start);
        let bindings = elapsed_bindings(&test_code, &functions, &line_offsets);
        if !bindings.is_empty() {
            for found in identifier_regex().find_iter(&test_code) {
                if active_binding(
                    &bindings,
                    found.as_str(),
                    found.start(),
                    function_at(found.start()),
                )
                .is_some_and(|binding| binding.clock)
                    && clock_is_verdict(&test_code, found.start(), found.end(), false)
                {
                    anchors.insert(found.start());
                }
            }
        }
        anchors
            .into_iter()
            .filter_map(|anchor| {
                let index = line_at(anchor);
                let allowed = [Some(index), index.checked_sub(1)]
                    .into_iter()
                    .flatten()
                    .any(|line| {
                        comments[line].is_some_and(|at| {
                            raw[line][at..]
                                .strip_prefix("//")
                                .unwrap()
                                .trim()
                                .strip_prefix("test-hygiene: allow-wall-clock-deadline")
                                .is_some_and(|reason| {
                                    reason.starts_with(char::is_whitespace)
                                        && !reason.trim().is_empty()
                                })
                        })
                    });
                if allowed {
                    return None;
                }
                // Keep the complete lexical statement span and its multiplicity.
                // Line numbers and whitespace changes must not churn the inventory;
                // another wait in the same function must still be a new dependency.
                let start = test_code[..anchor]
                    .rfind([';', '{', '}'])
                    .map_or(0, |at| at + 1);
                let end = test_code[anchor..]
                    .find([';', '{', '}'])
                    .map_or(test_code.len(), |at| anchor + at);
                Some(TimeDependency {
                    file: file.to_string(),
                    line: index + 1,
                    context: enclosing_function(&functions, index).map_or_else(
                        || MODULE_CONTEXT.to_string(),
                        |function| function.name.clone(),
                    ),
                    signature: test_code[start..end]
                        .chars()
                        .filter(|ch| !ch.is_whitespace())
                        .collect(),
                })
            })
            .collect()
    }

    struct ElapsedBinding<'a> {
        name: &'a str,
        origin: usize,
        active_from: usize,
        scope: (usize, usize),
        function: Option<usize>,
        clock: bool,
    }

    fn active_binding<'a, 's>(
        bindings: &'a [ElapsedBinding<'s>],
        name: &str,
        at: usize,
        function: Option<usize>,
    ) -> Option<&'a ElapsedBinding<'s>> {
        function?;
        bindings
            .iter()
            .filter(|binding| {
                binding.name == name
                    && binding.function == function
                    && binding.active_from <= at
                    && at < binding.scope.1
            })
            .max_by_key(|binding| (binding.scope.0, binding.active_from))
    }

    fn elapsed_bindings<'a>(
        code: &'a str,
        functions: &[FunctionRange],
        line_offsets: &[usize],
    ) -> Vec<ElapsedBinding<'a>> {
        let assignments: Vec<_> = elapsed_assignment_regex().captures_iter(code).collect();
        if assignments.is_empty() {
            return Vec::new();
        }
        let mut scopes = vec![(0, code.len())];
        let mut opened = Vec::new();
        for (at, ch) in code.char_indices() {
            match ch {
                '{' => opened.push(at),
                '}' => {
                    if let Some(start) = opened.pop() {
                        scopes.push((start, at));
                    }
                }
                _ => {}
            }
        }
        let scope_at = |at| {
            *scopes
                .iter()
                .filter(|(start, end)| *start <= at && at < *end)
                .max_by_key(|(start, _)| *start)
                .unwrap()
        };
        let function_at = |at| {
            let line = line_offsets.partition_point(|start| *start <= at) - 1;
            enclosing_function(functions, line).map(|function| function.start)
        };
        let mut bindings = Vec::new();
        for capture in local_declaration_regex().captures_iter(code) {
            let name = capture.get(1).unwrap();
            let start = capture.get(0).unwrap().start();
            let statement = code[..start].rfind([';', '{', '}']).map_or(0, |at| at + 1);
            let prefix = code[statement..start].trim();
            let conditional = matches!(prefix.split_whitespace().last(), Some("if" | "while"));
            if !prefix.is_empty() && !conditional {
                continue;
            }
            if !assignments
                .iter()
                .any(|assignment| assignment[1] == *name.as_str())
            {
                continue;
            }
            // Initializers see the old binding. A conditional let is active
            // only in its body; an ordinary let lasts through its own block.
            let mut depth = 0_i32;
            let end = code[name.end()..]
                .char_indices()
                .find_map(|(offset, ch)| {
                    match ch {
                        '{' if conditional && depth == 0 => return Some(name.end() + offset),
                        '(' | '[' | '{' => depth += 1,
                        ')' | ']' | '}' => depth -= 1,
                        ';' if depth == 0 => return Some(name.end() + offset),
                        _ => {}
                    }
                    None
                })
                .unwrap_or(code.len());
            bindings.push(ElapsedBinding {
                name: name.as_str(),
                origin: name.start(),
                active_from: end,
                scope: scope_at(if conditional { end } else { name.start() }),
                function: function_at(name.start()),
                clock: assignments
                    .iter()
                    .any(|assignment| assignment.get(1).unwrap().start() == name.start()),
            });
        }
        for assignment in assignments {
            let name = assignment.get(1).unwrap();
            if bindings
                .iter()
                .any(|binding| binding.origin == name.start())
            {
                continue;
            }
            // Retain the existing simple reassignment shape in its binding's scope.
            let function = function_at(name.start());
            let scope = active_binding(&bindings, name.as_str(), name.start(), function)
                .map(|binding| binding.scope)
                .unwrap_or_else(|| {
                    // Without a local declaration, a simple assignment may
                    // target a parameter. Keep it in this function's body,
                    // never an outer function's same-name binding.
                    function
                        .and_then(|start| {
                            scopes
                                .iter()
                                .filter(|(open, close)| {
                                    line_offsets[start] <= *open
                                        && *open <= name.start()
                                        && name.start() < *close
                                })
                                .min_by_key(|(open, _)| *open)
                                .copied()
                        })
                        .unwrap_or_else(|| scope_at(name.start()))
                });
            bindings.push(ElapsedBinding {
                name: name.as_str(),
                origin: name.start(),
                active_from: assignment.get(0).unwrap().end(),
                scope,
                function,
                clock: true,
            });
        }
        bindings
    }

    fn clock_is_verdict(code: &str, start: usize, end: usize, arithmetic: bool) -> bool {
        let before = code[..start].trim_end_matches(|ch: char| ch.is_whitespace() || ch == '(');
        let mut after = code[end..].trim_start();
        loop {
            if let Some(rest) = after.strip_prefix(')') {
                after = rest.trim_start();
            } else if let Some(found) = clock_conversion_regex()
                .find(after)
                .filter(|found| found.start() == 0)
            {
                after = after[found.end()..].trim_start();
            } else {
                break;
            }
        }
        before.ends_with(['<', '>'])
            || before.ends_with("<=")
            || before.ends_with(">=")
            || after.starts_with(['<', '>'])
            || (arithmetic
                && (after.starts_with(['+', '-'])
                    || after.starts_with(".checked_add")
                    || after.starts_with(".checked_sub")))
    }

    fn time_call_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(
                r"\b(?:recv_timeout|timeout|timeout_at|wait_for_recorded_event_with_timeout)\s*\(",
            )
            .unwrap()
        })
    }

    fn instant_now_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\bInstant\s*::\s*now\s*\(\s*\)").unwrap())
    }

    fn elapsed_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\.\s*elapsed\s*\(\s*\)").unwrap())
    }

    fn elapsed_assignment_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*=\s*[^=;{}][^;{}]*\.\s*elapsed\s*\(\s*\)")
                .unwrap()
        })
    }

    fn local_declaration_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\blet\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\b").unwrap())
    }

    fn identifier_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\b[A-Za-z_][A-Za-z0-9_]*\b").unwrap())
    }

    fn clock_conversion_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"^\.\s*as_[A-Za-z_]+\s*\(\s*\)").unwrap())
    }

    /// Files a `#[cfg(test)] mod <name>;` declaration pulls in.
    ///
    /// Such a file holds nothing but test code, yet the attribute that says so
    /// sits in the *declaring* module. Classifying it by its own contents made
    /// every line of it unscannable — 15 modules in this workspace, including
    /// `app_runtime/tests.rs`, which kept a `Duration::from_millis(25)` with a
    /// green gate and no baseline row.
    fn externally_declared_test_modules(files: &[PathBuf]) -> std::collections::BTreeSet<PathBuf> {
        let declaration = Regex::new(r"^\s*#\[cfg\(test\)\]\s*$").expect("cfg(test) line");
        let module = Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;")
            .expect("mod declaration");

        let mut declared = std::collections::BTreeSet::new();
        for file in files {
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            for (index, line) in lines.iter().enumerate() {
                if !line.contains("#[cfg(test)]") || !declaration.is_match(line) {
                    continue;
                }
                // The attribute may be followed by other attributes before the
                // declaration itself; skip them rather than give up.
                let Some(next) = lines[index + 1..]
                    .iter()
                    .find(|candidate| !candidate.trim().starts_with("#["))
                else {
                    continue;
                };
                let Some(captures) = module.captures(next) else {
                    continue;
                };
                let name = &captures[1];
                // `foo/mod.rs` and `lib.rs` declare siblings; `foo.rs` declares
                // children of its own directory.
                let base = match file.file_name().and_then(|n| n.to_str()) {
                    Some("mod.rs") | Some("lib.rs") | Some("main.rs") => {
                        file.parent().map(Path::to_path_buf)
                    }
                    _ => file.parent().map(|dir| dir.join(file.file_stem().unwrap())),
                };
                let Some(base) = base else { continue };
                for candidate in [
                    base.join(format!("{name}.rs")),
                    base.join(name).join("mod.rs"),
                ] {
                    if candidate.is_file() {
                        declared.insert(candidate);
                    }
                }
            }
        }
        declared
    }

    /// Every Rust file in the workspace that can hold test code.
    pub fn target_sources(root: &Path) -> Vec<Source> {
        let mut sources = Vec::new();
        let crates = root.join("crates");
        let mut crate_dirs: Vec<PathBuf> = std::fs::read_dir(&crates)
            .unwrap_or_else(|error| panic!("read {}: {error}", crates.display()))
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        crate_dirs.sort();

        for crate_dir in crate_dirs {
            for (sub, kind) in [
                ("tests", SourceKind::WholeFileIsTest),
                ("src", SourceKind::CfgTestBlocksOnly),
            ] {
                let dir = crate_dir.join(sub);
                if !dir.is_dir() {
                    continue;
                }
                let mut files = Vec::new();
                collect_rust_files(&dir, &mut files);
                files.sort();
                let declared_test_modules = match kind {
                    SourceKind::WholeFileIsTest => Default::default(),
                    SourceKind::CfgTestBlocksOnly => externally_declared_test_modules(&files),
                };
                for file in files {
                    let relative = file
                        .strip_prefix(root)
                        .expect("scanned file lives under the workspace root")
                        .to_string_lossy()
                        .replace('\\', "/");
                    let kind = if declared_test_modules.contains(&file) {
                        SourceKind::WholeFileIsTest
                    } else {
                        kind
                    };
                    sources.push(Source {
                        relative_path: relative,
                        kind,
                    });
                }
            }
        }

        sources
    }

    fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                collect_rust_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    pub fn scan_source(file: &str, source: &Lexed, kind: SourceKind) -> Vec<Finding> {
        let Lexed {
            raw, code, depths, ..
        } = source;
        let functions = function_ranges(code, depths);
        let scannable = scannable_lines(code, depths, kind);

        // Inspect complete calls so formatting a bind across lines cannot
        // bypass the rule. As with the other lexical rules, renamed imports
        // and arbitrary aliases are outside this scanner's contract.
        let joined = code.join("\n");
        let line_offsets: Vec<_> = std::iter::once(0)
            .chain(joined.match_indices('\n').map(|(offset, _)| offset + 1))
            .collect();
        let unchecked_binds: std::collections::BTreeSet<_> = socket_bind_regex()
            .find_iter(&joined)
            .filter(|bind| !checked_socket_path_regex().is_match(&joined[bind.end()..]))
            .map(|bind| line_offsets.partition_point(|start| *start <= bind.start()) - 1)
            .collect();
        // A process-env write split across lines is attributed to its first.
        let process_env_writes: std::collections::BTreeSet<_> = process_env_write_regex()
            .find_iter(&joined)
            .map(|call| line_offsets.partition_point(|start| *start <= call.start()) - 1)
            .collect();

        let mut findings = Vec::new();
        for (index, line) in code.iter().enumerate() {
            if !scannable[index] {
                continue;
            }
            for rule in Rule::ALL {
                let violates = if rule == Rule::UncheckedSocketBind {
                    unchecked_binds.contains(&index)
                } else if rule == Rule::ProcessEnvWrite {
                    process_env_writes.contains(&index)
                } else {
                    line_violates(rule, line)
                };
                if !violates {
                    continue;
                }
                if declared_allowed(rule, raw, index) {
                    continue;
                }
                let enclosing = enclosing_function(&functions, index);
                if rule == Rule::NativeWatcherDeadline
                    && !enclosing.is_some_and(|range| {
                        let body = code[range.start..=range.end].join(" ");
                        body.contains("recv_batch") && body.contains("timeout")
                    })
                {
                    continue;
                }
                if rule == Rule::UnlockedProcessEnv
                    && enclosing.is_some_and(|range| holds_env_lock(code, range))
                {
                    continue;
                }
                findings.push(Finding {
                    rule,
                    file: file.to_string(),
                    line: index + 1,
                    context: enclosing
                        .map(|range| range.name.clone())
                        .unwrap_or_else(|| MODULE_CONTEXT.to_string()),
                    snippet: raw[index].trim().to_string(),
                });
            }
        }

        findings
    }

    /// Context recorded for a violation that sits outside any function.
    const MODULE_CONTEXT: &str = "<module>";

    /// Identifiers that prove the shared process-state lock is held.
    const ENV_LOCK_MARKERS: [&str; 4] =
        ["env_test_lock", "env_lock", "ScopedEnvVar", "ScopedGwtHome"];

    /// The literal checks only spare the regex the lines it cannot match.
    fn line_violates(rule: Rule, code: &str) -> bool {
        match rule {
            Rule::ShortWallClock if !code.contains("Duration::from_") => false,
            Rule::UnlockedProcessEnv if !code.contains("env::") => false,
            Rule::NativeWatcherDeadline if !code.contains("start_watcher") => false,
            Rule::ProductionProbeDeadline if !code.contains("ResolvedContainerRuntime") => false,
            Rule::ShortWallClock => {
                if sub_millisecond_regex().is_match(code) {
                    return true;
                }
                short_millis_regex().captures_iter(code).any(|capture| {
                    capture[1]
                        .replace('_', "")
                        .parse::<u64>()
                        .is_ok_and(|value| value < SHORT_DURATION_THRESHOLD_MS)
                })
            }
            Rule::UnlockedProcessEnv => env_mutation_regex().is_match(code),
            Rule::NativeWatcherDeadline => native_watcher_regex().is_match(code),
            Rule::ProductionProbeDeadline => production_probe_regex().is_match(code),
            Rule::UncheckedSocketBind => false, // Complete calls are checked in scan_source.
            Rule::ProcessEnvWrite => false,     // Complete calls are checked in scan_source.
        }
    }

    /// An exception counts only when the marker carries a reason, on the
    /// offending line itself or on the line directly above it.
    fn declared_allowed(rule: Rule, raw: &[&str], index: usize) -> bool {
        let marker = rule.allow_marker();
        let mut candidates = vec![raw[index]];
        if index > 0 {
            candidates.push(raw[index - 1]);
        }
        candidates.iter().any(|line| match line.find(marker) {
            // SPEC #4072 FR-005: a process-env exception names its Issue too.
            // It must also be a comment, not text inside a string literal.
            Some(at) if rule == Rule::ProcessEnvWrite => {
                line[..at].trim_end().ends_with("//")
                    && issue_reason_regex().is_match(&line[at + marker.len()..])
            }
            Some(at) => !line[at + marker.len()..].trim().is_empty(),
            None => false,
        })
    }

    fn holds_env_lock(code: &[String], range: &FunctionRange) -> bool {
        code[range.start..=range.end]
            .iter()
            .any(|line| ENV_LOCK_MARKERS.iter().any(|marker| line.contains(marker)))
    }

    #[derive(Debug, Clone)]
    struct FunctionRange {
        name: String,
        start: usize,
        end: usize,
    }

    /// Innermost function containing `index`, if any.
    fn enclosing_function(functions: &[FunctionRange], index: usize) -> Option<&FunctionRange> {
        functions
            .iter()
            .rfind(|range| range.start <= index && index <= range.end)
    }

    fn function_ranges(code: &[String], depths: &[BraceDepth]) -> Vec<FunctionRange> {
        let mut ranges = Vec::new();
        for (index, line) in code.iter().enumerate() {
            if !line.contains("fn") {
                continue;
            }
            let Some(capture) = fn_declaration_regex().captures(line) else {
                continue;
            };
            let end = block_end(code, depths, index);
            ranges.push(FunctionRange {
                name: capture[1].to_string(),
                start: index,
                end,
            });
        }
        ranges
    }

    fn scannable_lines(code: &[String], depths: &[BraceDepth], kind: SourceKind) -> Vec<bool> {
        match kind {
            SourceKind::WholeFileIsTest => vec![true; code.len()],
            SourceKind::CfgTestBlocksOnly => {
                let mut scannable = vec![false; code.len()];
                for (index, line) in code.iter().enumerate() {
                    // `#[cfg(not(test))]` is the opposite of a test block, so
                    // it must not pull production code into the scan.
                    if !line.contains("#[cfg(")
                        || !cfg_test_regex().is_match(line)
                        || line.contains("not(")
                    {
                        continue;
                    }
                    let end = block_end(code, depths, index);
                    for flag in scannable.iter_mut().take(end + 1).skip(index) {
                        *flag = true;
                    }
                }
                scannable
            }
        }
    }

    /// Last line of the item that starts at `start`: the line where the brace
    /// depth returns to where it was, or the statement's own `;` when the item
    /// has no block at all.
    fn block_end(code: &[String], depths: &[BraceDepth], start: usize) -> usize {
        let outer = depths[start].before;
        let mut opened = false;
        for index in start..code.len() {
            if code[index].contains('{') {
                opened = true;
            }
            if opened && depths[index].after <= outer {
                return index;
            }
            if !opened && code[index].contains(';') {
                return index;
            }
        }
        code.len().saturating_sub(1)
    }

    #[derive(Debug, Clone, Copy)]
    struct BraceDepth {
        before: i32,
        after: i32,
    }

    fn brace_depths(code: &[String]) -> Vec<BraceDepth> {
        let mut depths = Vec::with_capacity(code.len());
        let mut depth = 0_i32;
        for line in code {
            let before = depth;
            for ch in line.chars() {
                match ch {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            depths.push(BraceDepth {
                before,
                after: depth,
            });
        }
        depths
    }

    /// Blanks out comments, string literals and char literals so that a
    /// `Duration::from_millis(1)` written inside a fixture string or a doc
    /// comment is not mistaken for test code. Braces and quotes inside those
    /// spans would otherwise also desynchronise the depth tracking.
    fn lex_source(raw: &[&str]) -> Vec<(String, Option<usize>)> {
        let mut block_comment_depth = 0_usize;
        let mut raw_string_hashes: Option<usize> = None;
        let mut quoted_string = false;
        raw.iter()
            .map(|line| {
                strip_line(
                    line,
                    &mut block_comment_depth,
                    &mut raw_string_hashes,
                    &mut quoted_string,
                )
            })
            .collect()
    }

    fn strip_line(
        line: &str,
        block_comment_depth: &mut usize,
        raw_string_hashes: &mut Option<usize>,
        quoted_string: &mut bool,
    ) -> (String, Option<usize>) {
        let chars: Vec<char> = line.chars().collect();
        let mut out = String::with_capacity(line.len());
        let mut index = 0;
        let mut comment = None;

        while index < chars.len() {
            if let Some(hashes) = *raw_string_hashes {
                if chars[index] == '"' && trailing_hashes(&chars, index + 1) >= hashes {
                    *raw_string_hashes = None;
                    index += 1 + hashes;
                } else {
                    index += 1;
                }
                continue;
            }

            if *block_comment_depth > 0 {
                if starts_with(&chars, index, "*/") {
                    *block_comment_depth -= 1;
                    index += 2;
                } else if starts_with(&chars, index, "/*") {
                    *block_comment_depth += 1;
                    index += 2;
                } else {
                    index += 1;
                }
                continue;
            }

            if *quoted_string {
                if chars[index] == '\\' {
                    index += 2;
                } else {
                    if chars[index] == '"' {
                        *quoted_string = false;
                    }
                    index += 1;
                }
                continue;
            }

            // Every remaining construct starts with one of these characters.
            if !matches!(chars[index], '/' | 'b' | 'r' | '"' | '\'') {
                out.push(chars[index]);
                index += 1;
                continue;
            }

            if starts_with(&chars, index, "//") {
                comment = line.char_indices().nth(index).map(|(offset, _)| offset);
                break;
            }
            if starts_with(&chars, index, "/*") {
                *block_comment_depth += 1;
                index += 2;
                continue;
            }

            let raw_start = if starts_with(&chars, index, "br") {
                index + 1
            } else {
                index
            };
            if chars.get(raw_start) == Some(&'r')
                && !is_ident_char(chars.get(index.wrapping_sub(1)).copied())
            {
                let hashes = trailing_hashes(&chars, raw_start + 1);
                if chars.get(raw_start + 1 + hashes) == Some(&'"') {
                    *raw_string_hashes = Some(hashes);
                    index = raw_start + 1 + hashes + 1;
                    continue;
                }
            }

            if chars[index] == '"' {
                *quoted_string = true;
                index += 1;
                continue;
            }

            if chars[index] == '\'' {
                let mut end = index + 1;
                if chars.get(end) == Some(&'\\') {
                    end += 2;
                } else {
                    end += 1;
                }
                if chars.get(end) == Some(&'\'') {
                    index = end + 1;
                    continue;
                }
            }

            out.push(chars[index]);
            index += 1;
        }

        (out, comment)
    }

    fn trailing_hashes(chars: &[char], from: usize) -> usize {
        chars[from.min(chars.len())..]
            .iter()
            .take_while(|ch| **ch == '#')
            .count()
    }

    fn starts_with(chars: &[char], index: usize, pattern: &str) -> bool {
        pattern
            .chars()
            .enumerate()
            .all(|(offset, expected)| chars.get(index + offset) == Some(&expected))
    }

    fn is_ident_char(ch: Option<char>) -> bool {
        ch.is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
    }

    fn short_millis_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(r"\bDuration::from_millis\(\s*([0-9_]+)\s*\)").expect("valid regex")
        })
    }

    fn native_watcher_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\bstart_watcher\s*\(").expect("valid regex"))
    }

    fn production_probe_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(r"\bResolvedContainerRuntime\s*::\s*resolve\s*\(").expect("valid regex")
        })
    }

    fn socket_bind_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(r"\b(?:UnixListener|UnixDatagram|IpcListener)\s*::\s*bind\s*\(")
                .expect("valid regex")
        })
    }

    fn checked_socket_path_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(r"^\s*(?:(?:gwt_core|crate)::test_support::)?checked_socket_path\s*\(")
                .expect("valid regex")
        })
    }

    fn sub_millisecond_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\bDuration::from_(?:nanos|micros)\(").expect("valid regex"))
    }

    fn env_mutation_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(r"\benv::(?:set_var|remove_var|set_current_dir)\s*\(").expect("valid regex")
        })
    }

    fn process_env_write_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(
                r"\b(?:env\s*::\s*(?:set_var|remove_var)|ScopedEnvVar\s*::\s*(?:set|unset))\s*\(",
            )
            .expect("valid regex")
        })
    }

    /// Lines (1-based) of production code, outside `#[cfg(test)]` blocks and
    /// comments, that read HOME / USERPROFILE from `std::env` or call
    /// `dirs::home_dir()` directly (SPEC #4072 AC-3). One finding per line.
    ///
    /// A helper that forwards its key (`fn env_path(key) { std::env::var_os(key) }`)
    /// hides the literal, so in a file whose production code names HOME or
    /// USERPROFILE every dynamic-key `std::env` read is reported as well.
    pub fn production_home_reads(source: &Lexed) -> Vec<(usize, String)> {
        let raw = &source.raw;
        let tests = scannable_lines(&source.code, &source.depths, SourceKind::CfgTestBlocksOnly);
        let production: Vec<(usize, &str)> = (0..raw.len())
            .filter(|index| !tests[*index])
            .map(|index| (index, source.uncommented(index)))
            .collect();
        let names_home = production
            .iter()
            .any(|(_, line)| line.contains("\"HOME\"") || line.contains("\"USERPROFILE\""));
        production
            .into_iter()
            .filter(|(_, line)| line.contains("env::var") || line.contains("dirs::home_dir"))
            .filter(|(_, line)| {
                direct_home_read_regex().is_match(line)
                    || (names_home && dynamic_env_read_regex().is_match(line))
            })
            .filter(|(index, _)| !home_seam_allowed(raw, *index))
            .map(|(index, _)| (index + 1, raw[index].trim().to_string()))
            .collect()
    }

    /// How often production code reads the process env itself.
    pub fn production_env_reads(source: &Lexed) -> usize {
        static RE: OnceLock<Regex> = OnceLock::new();
        let read = RE.get_or_init(|| {
            Regex::new(r"\bstd::env::vars?(?:_os)?\b").expect("valid regex")
        });
        let tests = scannable_lines(&source.code, &source.depths, SourceKind::CfgTestBlocksOnly);
        (0..source.raw.len())
            .filter(|index| !tests[*index])
            .map(|index| read.find_iter(source.uncommented(index)).count())
            .sum()
    }

    /// Lines (1-based) of test code, outside comments, that read HOME or
    /// USERPROFILE from `std::env` (Issue #8954).
    pub fn test_home_reads(source: &Lexed, kind: SourceKind) -> Vec<(usize, String)> {
        let raw = &source.raw;
        let tests = scannable_lines(&source.code, &source.depths, kind);
        (0..raw.len())
            .filter(|index| tests[*index])
            .filter(|index| source.raw[*index].contains("env::var"))
            .filter(|index| process_home_read_regex().is_match(source.uncommented(*index)))
            .filter(|index| !home_seam_allowed(raw, *index))
            .map(|index| (index + 1, raw[index].trim().to_string()))
            .collect()
    }

    fn process_home_read_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(r#"(?:\bstd::|(?:^|[^:\w]))env::var(?:_os)?\s*\(\s*"(?:HOME|USERPROFILE)""#)
                .expect("valid regex")
        })
    }

    /// A read whose subject is the process env itself (a guard restoring it)
    /// is declared on the line or the line above, with a reason.
    fn home_seam_allowed(raw: &[&str], index: usize) -> bool {
        const MARKER: &str = "// home-seam: allow";
        [Some(index), index.checked_sub(1)]
            .into_iter()
            .flatten()
            .any(|line| {
                raw[line]
                    .split_once(MARKER)
                    .is_some_and(|(_, reason)| reason.starts_with(' ') && !reason.trim().is_empty())
            })
    }

    fn dynamic_env_read_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            Regex::new(
                r"(?:\bstd::|(?:^|[^:\w]))env::var(?:_os)?\s*\(\s*[&*]*[a-z_][a-z0-9_]*\s*\)",
            )
            .expect("valid regex")
        })
    }

    fn direct_home_read_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| {
            // `env::` qualified by another crate (gwt_core::env) is the seam.
            Regex::new(
                r#"(?:\bstd::|(?:^|[^:\w]))env::var(?:_os)?\s*\(\s*"(?:HOME|USERPROFILE)"|\bdirs::home_dir\s*\("#,
            )
            .expect("valid regex")
        })
    }

    fn issue_reason_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"^\s+#\d+\s+\S").expect("valid regex"))
    }

    fn fn_declaration_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)").expect("valid regex"))
    }

    fn cfg_test_regex() -> &'static Regex {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"#\[cfg\((?:[^\]]*[(,\s])?test[),\s]").expect("valid regex"))
    }
}
