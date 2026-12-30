//! Performance regression gate (SPEC #3700 FR-008, Issue #4145 AC-5).
//!
//! FR-008 asks for a same-run relative basis, with absolute values reserved for
//! "obviously abnormal" ceilings. #3699 is the reason: CI machines vary enough
//! that a tight absolute threshold turns into a flaky test rather than a
//! regression signal.
//!
//! So this file gates four things:
//! 1. Budget enforcement itself — deterministic, no timing involved. If
//!    smoothing or the summary stops flagging a sustained overage, this fails.
//! 2. The collector's own cost — a representative burst must stay inside the
//!    normative UI response budget per sample, which is three orders of
//!    magnitude above what the path actually costs.
//! 3. Aggregation scaling — a same-run relative check on cumulative allocation
//!    bytes that catches a `summarize` whose allocation grows quadratically.
//! 4. Session census — cumulative allocation bytes and no Session ledger decode
//!    for six thousand historical runtime namespaces.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    time::{Duration, Instant},
};

use gwt::perf::{
    budget::PerfBudgets,
    global::PerfRuntime,
    route::startup_route_wait,
    smoothing::ViolationSmoother,
    summary::{percentile, read_records_from_dir, summarize, PerfFilter, PerfLogRecord},
    PerfRoute,
};
use gwt_config::PerfConfig;
use gwt_core::{paths::gwt_logs_dir, test_support::ScopedGwtHome};

#[test]
fn capability_pane_send_uses_the_instrumented_owner_writer() {
    // A Windows checkout may end its lines with `\r\n`.
    let dispatch = include_str!("../src/project_runtime/agent_dispatch.rs").replace("\r\n", "\n");
    let send_arm = dispatch
        .split_once("AgentFrontendRequest::SendInput { text, request_id } => {")
        .expect("production capability pane.send")
        .1
        .split_once("AgentFrontendRequest::CloseWork {")
        .expect("end of pane.send arm")
        .0;
    assert!(send_arm.contains("write_current_pane_input("));
    // The live Shell regression drives this same writer and requires its sample.
    let body = |signature: &str| {
        dispatch
            .split_once(signature)
            .expect("owner's typed prompt writer")
            .1
            .split_once("\n}\n")
            .expect("end of typed prompt writer")
            .0
    };
    assert!(body("pub fn write_current_pane_input(").contains("write_current_pane_input_noting("));
    let writer = body("pub(crate) fn write_current_pane_input_noting(");
    assert!(writer.contains("RouteTimer::start(crate::perf::PerfRoute::PromptSend)"));
}

struct CensusCountingAllocator;

#[global_allocator]
static CENSUS_ALLOCATOR: CensusCountingAllocator = CensusCountingAllocator;

thread_local! {
    // Disabled outside the measured pass; parallel tests have separate counters.
    // Count cumulative successful allocation requests, not heap retained after frees.
    static CENSUS_ALLOCATED_BYTES: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_census_allocation(bytes: usize) {
    let _ = CENSUS_ALLOCATED_BYTES.try_with(|counter| {
        counter.set(counter.get().map(|total| total.saturating_add(bytes)));
    });
}

// SAFETY: every operation delegates its original pointer/layout to System.
// The counter neither allocates nor changes allocation ownership or alignment.
unsafe impl GlobalAlloc for CensusCountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: GlobalAlloc's caller supplies a valid allocation layout.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_census_allocation(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the same valid layout is passed to System's zeroed allocator.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_census_allocation(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr and layout retain System's allocation contract.
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's original allocation and new size go unchanged to System.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_census_allocation(new_size);
        }
        new_ptr
    }
}

/// Issue #5383 AC-2: historical namespaces must not pay for Session TOML decode.
/// Elapsed time is diagnostic only: instrumentation and filesystem contention
/// do not change the read/allocation work this fixture accepts.
#[test]
fn session_census_with_six_thousand_dead_namespaces_stays_within_read_budget() {
    let temp = tempfile::tempdir().expect("isolated census fixture");
    let project = temp.path().join("project");
    let sessions = temp.path().join("sessions");
    std::fs::create_dir_all(&project).expect("fixture project");
    let mut session =
        gwt_agent::Session::new(&project, "census-history", gwt_agent::AgentId::Codex);
    session.id = "dead-history".to_string();
    session.project_state_root = Some(project.clone());
    // A representative ledger is shared: the old path decoded it once per namespace.
    session.launch_args = vec!["x".repeat(5 * 1024)];
    session.save(&sessions).expect("valid Session ledger");
    // A dead namespace must be pruned before decoding its ledger. An invalid
    // ledger makes an accidental read observable as an inventory uncertainty,
    // independent of the runner's speed.
    std::fs::write(sessions.join("dead-history.toml"), "invalid TOML = [")
        .expect("poison historical Session ledger");
    let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Stopped);
    runtime.host_started_at = Some(1);
    let runtime_json = serde_json::to_vec(&runtime).expect("valid runtime JSON");
    for index in 0..6000 {
        // Keep Unix pid_t positive so the probe cannot address a process group.
        let host_pid = i32::MAX as u32 - index;
        assert!(
            !gwt::process::is_host_process_alive(host_pid),
            "fixture namespace must be dead: {host_pid}"
        );
        let path = gwt_agent::runtime_state_path_for_pid(&sessions, host_pid, &session.id);
        std::fs::create_dir_all(path.parent().expect("runtime namespace"))
            .expect("create dead namespace");
        std::fs::write(path, &runtime_json).expect("write runtime JSON");
    }

    CENSUS_ALLOCATED_BYTES.with(|counter| counter.set(Some(0)));
    let started = Instant::now();
    let inventory = gwt::session_inventory::observe_sessions(&project, &sessions);
    let elapsed = started.elapsed();
    let allocated_bytes = CENSUS_ALLOCATED_BYTES
        .with(|counter| counter.replace(None))
        .expect("active allocation measurement");
    eprintln!(
        "6000 dead namespace census: {elapsed:?}, {allocated_bytes} allocated bytes (allocation budget <50MB)"
    );
    assert!(inventory.sessions.is_empty());
    assert!(inventory.uncertainties.is_empty());
    assert!(
        allocated_bytes < 50_000_000,
        "dead namespace census allocation budget exceeded: {allocated_bytes} bytes"
    );
}

fn sample_record(target: &str, value: f64) -> PerfLogRecord {
    PerfLogRecord {
        schema_version: 1,
        record_type: "sample".to_string(),
        timestamp: gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 9, 8, 10, 0, 0)
            .expect("valid timestamp"),
        stream: "ui".to_string(),
        target: target.to_string(),
        value,
        unit: "ms".to_string(),
        role: None,
        budget: None,
        consecutive_count: None,
        duration_seconds: None,
        detector_version: None,
        startup: None,
        developer_mode: None,
    }
}

/// A sustained overage must be detectable, or every budget in the program is
/// decorative. This is the regression FR-008 exists to prevent.
#[test]
fn a_sustained_budget_overage_still_fails_the_budget_check() {
    let budgets = PerfBudgets::default();
    let budget = PerfRoute::PaneClose.budget_ms(&budgets);
    let over_budget = budget * 4.0;

    let mut smoother = ViolationSmoother::new();
    let base = gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 9, 8, 10, 0, 0)
        .expect("valid timestamp");
    let violation = (0..3)
        .filter_map(|step| {
            smoother.observe(
                &PerfRoute::PaneClose.target(),
                over_budget,
                budget,
                base + time::Duration::milliseconds(step * 10),
            )
        })
        .next()
        .expect("three consecutive overages must be a violation");
    assert_eq!(violation.budget(), budget);

    let records: Vec<PerfLogRecord> = (0..3)
        .map(|_| sample_record(&PerfRoute::PaneClose.target(), over_budget))
        .collect();
    let summary = summarize(&records, &budgets, None);
    assert!(
        summary.targets[0].over_budget,
        "p95 {} must be reported over the {budget}ms budget",
        summary.targets[0].p95
    );
}

/// An in-budget series must not be reported as a violation, or the gate cries
/// wolf and stops being actionable (FR-006 acceptance scenario 7).
#[test]
fn an_in_budget_series_is_not_flagged() {
    let budgets = PerfBudgets::default();
    let budget = PerfRoute::ProjectSwitch.budget_ms(&budgets);

    let records: Vec<PerfLogRecord> = (0..100)
        .map(|step| {
            sample_record(
                &PerfRoute::ProjectSwitch.target(),
                budget / 2.0 + f64::from(step % 5),
            )
        })
        .collect();

    let summary = summarize(&records, &budgets, None);
    assert!(!summary.targets[0].over_budget);
    assert_eq!(summary.violation_count, 0);
}

/// Issue #8105 AC-3: gwt never opens a browser itself, so the wall time from
/// process entry to the first surfaces-ready report includes however long the
/// person left the tray alone. The startup route must record only the time
/// they waited on gwt: until it could be opened, plus from their navigation
/// to ready. Recording the raw wall time again puts every late open over the
/// budget, which is the 119-140 s series this Issue was filed for.
#[test]
fn startup_route_excludes_the_time_gwt_waited_for_a_page_to_be_opened() {
    let budgets = PerfBudgets::default();
    let openable = Duration::from_millis(150);
    let navigation_to_ready = Duration::from_millis(900);

    let records: Vec<PerfLogRecord> = [0, 120, 140, 380]
        .into_iter()
        .map(|left_alone_secs| {
            let elapsed = openable + Duration::from_secs(left_alone_secs) + navigation_to_ready;
            let wait = startup_route_wait(elapsed, Some(openable), Some(900.0));
            let wait_ms = wait.as_secs_f64() * 1_000.0;
            assert!(
                (wait_ms - 1_050.0).abs() < 1.0,
                "left alone for {left_alone_secs}s: the route must stay at 1050ms, got {wait_ms}ms"
            );
            sample_record(&PerfRoute::Startup.target(), wait_ms)
        })
        .collect();

    let summary = summarize(&records, &budgets, None);
    assert!(
        !summary.targets[0].over_budget,
        "p95 {} must stay inside the startup budget",
        summary.targets[0].p95
    );
}

/// Issue #8105: the exclusion must not hide a startup that really is slow, and
/// time it cannot attribute to the person stays in the sample.
#[test]
fn startup_route_keeps_slow_and_unattributable_time() {
    let budgets = PerfBudgets::default();
    let budget = PerfRoute::Startup.budget_ms(&budgets);
    let openable = Duration::from_millis(150);
    let elapsed = Duration::from_secs(140);
    let wait_ms = |navigation_ms| {
        startup_route_wait(elapsed, Some(openable), navigation_ms).as_secs_f64() * 1_000.0
    };

    // The page itself took five seconds after the person opened it.
    let slow = wait_ms(Some(5_000.0));
    assert!((slow - 5_150.0).abs() < 1.0, "got {slow}ms");
    assert!(slow > budget);

    // A frontend that reports no navigation time, or a broken one.
    for navigation_ms in [None, Some(f64::NAN), Some(f64::INFINITY), Some(-1.0)] {
        assert_eq!(wait_ms(navigation_ms), 140_000.0, "{navigation_ms:?}");
    }
    // A tab that was already open when the process started waited throughout.
    assert_eq!(wait_ms(Some(3_600_000.0)), 140_000.0);
    // A page navigated before gwt was openable waited throughout as well.
    assert_eq!(wait_ms(Some(139_900.0)), 140_000.0);
    // Without the openable instant nothing can be attributed to the person.
    assert_eq!(
        startup_route_wait(elapsed, None, Some(900.0)),
        Duration::from_secs(140)
    );
}

/// Issue #4292: each CLI process sees only one measurement per target, so
/// violations must survive real process exits, not only runtime recreation.
#[test]
fn sustained_route_and_operation_overages_survive_separate_processes() {
    const CHILD_HOME: &str = "GWT_PERF_REGRESSION_CHILD_HOME";
    let config = PerfConfig::default();
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        let _gwt_home = ScopedGwtHome::set(std::path::PathBuf::from(home));
        let mut runtime =
            PerfRuntime::appending_to_established_log(&config).expect("child perf runtime");
        assert!(
            runtime.is_enabled(),
            "the parent established the fixture log"
        );
        for route in PerfRoute::ALL {
            let elapsed = Duration::from_secs_f64(route.budget_ms(runtime.budgets()) / 500.0);
            runtime.record_route(route, elapsed);
        }
        runtime.record_operation("issue.view", Duration::from_millis(500), true);
        return;
    }

    let home = tempfile::tempdir().expect("isolated perf HOME");
    let _gwt_home = ScopedGwtHome::set(home.path());
    drop(PerfRuntime::from_config(&config).expect("establish fixture log like the GUI"));
    for _ in 0..3 {
        let output = gwt_core::process::hidden_command(
            std::env::current_exe().expect("current test binary"),
        )
        .args([
            "--exact",
            "perf_regression_test::sustained_route_and_operation_overages_survive_separate_processes",
        ])
        .env(CHILD_HOME, home.path())
        .output()
        .expect("run a separate perf collector process");
        assert!(
            output.status.success(),
            "child collector failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let records = read_records_from_dir(&gwt_logs_dir().join("perf"), &PerfFilter::default())
        .expect("read cross-process evidence");
    for target in PerfRoute::ALL
        .map(PerfRoute::target)
        .into_iter()
        .chain(["gwtd:issue.view".to_string()])
    {
        let target_records: Vec<_> = records
            .iter()
            .filter(|record| record.target == target)
            .collect();
        assert_eq!(
            target_records
                .iter()
                .filter(|record| record.is_sample())
                .count(),
            3,
            "{target}"
        );
        assert_eq!(
            target_records
                .iter()
                .filter(|record| record.is_violation())
                .count(),
            1,
            "{target}"
        );
        assert!(
            target_records
                .iter()
                .all(|record| record.detector_version == Some(1)),
            "{target}"
        );
    }
}

/// The collector must stay far inside the budget of the routes it measures.
/// Issue #3264 is the precedent: instrumentation that costs as much as the work
/// it observes becomes the perf bug. The ceiling is deliberately the normative
/// UI budget — three orders of magnitude above the real cost — so this fails on
/// a genuine regression and not on a slow CI runner.
#[test]
fn collecting_one_sample_stays_far_inside_the_ui_response_budget() {
    let home = tempfile::tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(home.path());
    let mut runtime = PerfRuntime::from_config(&PerfConfig::default()).expect("perf runtime");

    // test-hygiene: allow-short-duration Recorded sample value, not a wait; nothing sleeps for it.
    let sample = Duration::from_millis(1);

    // Warm the daily file open and the first allocation out of the sample.
    runtime.record_route(PerfRoute::PromptSend, sample);

    let mut costs = Vec::with_capacity(500);
    for _ in 0..500 {
        let started = Instant::now();
        runtime.record_route(PerfRoute::PromptSend, sample);
        costs.push(started.elapsed().as_secs_f64() * 1_000.0);
    }

    let budget = PerfBudgets::default().ui_response_ms;
    let p95 = percentile(&costs, 0.95);
    assert!(
        p95 < budget,
        "collecting one perf sample cost p95 {p95}ms, over the {budget}ms UI response budget"
    );

    let records = read_records_from_dir(&gwt_logs_dir().join("perf"), &PerfFilter::default())
        .expect("read perf records");
    assert!(
        !records.is_empty(),
        "the burst must have persisted samples, otherwise the cost measured nothing"
    );
}

/// Same-run relative basis (FR-008): aggregating ten times the records must not
/// allocate anywhere near a hundred times as much. Cumulative allocation is the
/// measured work because it is identical on every run: the elapsed-time ratio
/// this test used before moved with runner load and failed CI on a correct
/// `summarize` (SPEC #4740). It catches per-record work that grows with the
/// records already aggregated whenever that work allocates (re-cloning the
/// accumulated values, rebuilding the index). Superlinear work that allocates
/// nothing is not measured here.
#[test]
fn summary_aggregation_scales_linearly_with_the_record_count() {
    let budgets = PerfBudgets::default();
    let small: Vec<PerfLogRecord> = (0..2_000)
        .map(|step| {
            sample_record(
                &format!("route:target-{}", step % 200),
                f64::from(step % 97),
            )
        })
        .collect();
    let large: Vec<PerfLogRecord> = (0..20_000)
        .map(|step| {
            sample_record(
                &format!("route:target-{}", step % 200),
                f64::from(step % 97),
            )
        })
        .collect();

    let small_bytes = summarize_allocated_bytes(&small, &budgets);
    let large_bytes = summarize_allocated_bytes(&large, &budgets);

    let ratio = large_bytes as f64 / small_bytes as f64;
    eprintln!("summarize allocated {small_bytes} bytes for 2000 records, {large_bytes} for 20000 ({ratio:.2}x)");
    assert!(
        ratio < 10.0,
        "aggregating 10x the records allocated {ratio:.1}x as much \
         ({small_bytes} -> {large_bytes} bytes); \
         summarize must stay linear in the record count"
    );
}

fn summarize_allocated_bytes(records: &[PerfLogRecord], budgets: &PerfBudgets) -> usize {
    CENSUS_ALLOCATED_BYTES.with(|counter| counter.set(Some(0)));
    let summary = summarize(records, budgets, None);
    let allocated_bytes = CENSUS_ALLOCATED_BYTES
        .with(|counter| counter.replace(None))
        .expect("active allocation measurement");
    assert!(summary.sample_count > 0);
    assert!(allocated_bytes > 0, "summarize must have been measured");
    allocated_bytes
}
