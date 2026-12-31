//! SPEC-6 Phase 5 — end-to-end logging init test.
//!
//! Verifies that `gwt_core::logging::init` wires a non-blocking JSONL
//! writer that a `tracing::info!` call reaches within a short
//! deadline. Because `init` installs a **global** default subscriber
//! we must run this test in its own binary — hence the dedicated
//! integration test file.

use std::time::{Duration, Instant};

use gwt_core::logging::{current_log_file, init, read_log_file, LogLevel, LoggingConfig};
use gwt_core::process_console::ProcessKind;

#[test]
fn init_writes_tracing_events_as_jsonl_to_gwt_log() {
    // SAFETY: `init` installs a global subscriber, so this test must
    // be the only one in this crate binary that calls it.
    let _rust_log = gwt_core::env::ScopedEnvOverride::unset("RUST_LOG");
    let dir = tempfile::tempdir().expect("tempdir");
    let config = LoggingConfig {
        log_dir: dir.path().to_path_buf(),
        default_level: LogLevel::Debug,
        config_file_level: None,
        retention_days: 0, // disable housekeeping — test has a clean dir
    };

    let mut handles = init(config).expect("init should succeed");
    let mut live = handles.take_ui_rx().expect("live log receiver");

    tracing::info!(
        target: "gwt_core::logging::test",
        session_id = "abc-123",
        "hello from test"
    );
    tracing::warn!(target: "gwt_core::logging::test", "warning sample");
    tracing::info!(target: "gwt.process.line", "live only");

    // SPEC-2809 revised — the Console window only shows actual
    // subprocess stdout/stderr (terminal-like view); gwt-domain
    // tracing events like `gwt::index` must NOT be teed into the
    // ProcessConsoleHub. They are surfaced by the Logs window via the
    // canonical JSONL log file. This assertion guards the contract.
    tracing::info!(
        target: "gwt::index",
        worktree = "test-wt",
        "index status runner kicked"
    );

    let hub_snapshot_runner = handles
        .process_console_hub
        .snapshot_kind(ProcessKind::IndexRunner);
    assert!(
        hub_snapshot_runner.is_empty(),
        "expected IndexRunner hub buffer to remain empty (no tee from `gwt::index` tracing), got: {:?}",
        hub_snapshot_runner
            .iter()
            .map(|l| l.message.as_str())
            .collect::<Vec<_>>()
    );

    // Drop the handles BEFORE reading the log file. `WorkerGuard::drop`
    // asks the non-blocking writer thread to flush, but waits for it only
    // for a bounded time, so the flushed content itself is the event: poll
    // the file until it appears.
    drop(handles);

    let log_path = current_log_file(dir.path());
    let started = Instant::now();
    let mut content = std::fs::read_to_string(&log_path).unwrap_or_default();
    while !content.contains("hello from test") {
        assert!(
            // test-hygiene: allow-wall-clock-deadline Hang guard only; the flushed log content decides the verdict.
            started.elapsed() < gwt_core::deadline_budget::HANG_GUARD,
            "expected hello event in log file, got: {content}"
        );
        // test-hygiene: allow-short-duration Polling interval while the flushed log becomes visible; the content decides.
        std::thread::sleep(Duration::from_millis(20));
        content = std::fs::read_to_string(&log_path).unwrap_or_default();
    }

    assert!(
        content.contains("hello from test"),
        "expected hello event in log file, got: {content}"
    );
    assert!(
        content.contains("\"level\":\"INFO\"") || content.contains("\"level\": \"INFO\""),
        "expected level=INFO in log file, got: {content}"
    );
    assert!(
        content.contains("gwt_core::logging::test"),
        "expected target in log file"
    );
    assert!(
        content.contains("session_id") && content.contains("abc-123"),
        "expected structured field session_id=abc-123, got: {content}"
    );
    assert!(
        content.contains("warning sample"),
        "expected warn event in log file"
    );

    // SPEC-1924 US-14 / T-LFR-006: the on-disk JSONL produced by the live
    // writer must be replayable by the new reader without any skipped lines.
    let outcome = read_log_file(&log_path).expect("read_log_file should succeed");
    assert_eq!(
        outcome.diagnostics.skipped, 0,
        "writer/reader shape mismatch: read_log_file skipped {} line(s)",
        outcome.diagnostics.skipped
    );
    assert!(
        outcome
            .entries
            .iter()
            .any(|e| e.message == "hello from test" && e.source == "gwt_core::logging::test"),
        "expected hello event to round-trip via read_log_file, got: {:?}",
        outcome.entries
    );
    assert!(
        outcome
            .entries
            .iter()
            .any(|e| e.message == "warning sample"
                && e.severity == gwt_core::logging::LogLevel::Warn),
        "expected warn event to round-trip via read_log_file with Warn severity"
    );

    // Issue #5016 T-LGRD: the live copy and the file copy of one event carry
    // the same timestamp, so the Logs window can tell they are one alert.
    let live: Vec<_> = std::iter::from_fn(|| live.try_recv().ok()).collect();
    for message in ["hello from test", "warning sample"] {
        let stamp = |events: &[gwt_core::logging::LogEvent]| {
            events
                .iter()
                .find(|event| event.message == message)
                .map(|event| event.timestamp)
        };
        assert!(stamp(&live).is_some(), "expected a live copy of {message}");
        assert_eq!(stamp(&live), stamp(&outcome.entries), "{message}");
    }
    // An event the file skips never inherits the previous event's time.
    let unsaved = live
        .iter()
        .find(|event| event.message == "live only")
        .expect("live-only event");
    assert!(live
        .iter()
        .all(|event| event.id == unsaved.id || event.timestamp != unsaved.timestamp));
}
