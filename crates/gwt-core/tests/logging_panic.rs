//! A panic must leave its reason in the log file before the process ends.
//!
//! `init` installs a global subscriber and a panic hook, so this test has its
//! own binary, and the panic happens in a child that aborts like a release
//! build does.

use gwt_core::logging::{current_log_file, init, read_log_file, LogLevel, LoggingConfig};

const LOG_DIR: &str = "GWT_TEST_PANIC_LOG_DIR";

#[test]
fn a_panic_leaves_its_reason_in_the_log() {
    if let Some(log_dir) = std::env::var_os(LOG_DIR) {
        let _handles = init(LoggingConfig {
            log_dir: log_dir.into(),
            default_level: LogLevel::Info,
            config_file_level: None,
            retention_days: 0,
        })
        .expect("init");
        let _ = std::panic::catch_unwind(|| panic!("the {} broke", "seat"));
        // No destructor runs and no writer thread is waited for.
        std::process::abort();
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let output = gwt_core::process::hidden_command(std::env::current_exe().expect("test binary"))
        .args(["--exact", "a_panic_leaves_its_reason_in_the_log"])
        .env(LOG_DIR, dir.path())
        .output()
        .expect("child");
    assert!(!output.status.success(), "the child aborts");

    let log = current_log_file(dir.path());
    let outcome = read_log_file(&log).expect("log file");
    assert_eq!(outcome.diagnostics.skipped, 0);
    let entry = outcome
        .entries
        .iter()
        .find(|entry| entry.source == "gwt_core::panic")
        .expect("the panic was recorded");
    assert_eq!(entry.severity, LogLevel::Error);
    let text = std::fs::read_to_string(&log).expect("log text");
    assert!(text.contains("the seat broke"), "{text}");
    assert!(text.contains("logging_panic.rs"), "{text}");
}
