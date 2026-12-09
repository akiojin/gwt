//! Issue #8121 regression: gated spawn failure paths must not leak PTY
//! descriptors. The ungated spawn/drop cycles are covered by the #4142
//! tests in `pane.rs` / `manager.rs`; the start-gate paths below were not.
#![cfg(unix)]

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    thread,
    time::Duration,
};

use gwt_terminal::{
    pty::{run_start_gate_from_env, SpawnConfig},
    PtyHandle,
};

const HELPER_ROLE_ENV: &str = "GWT_TERMINAL_FD_TEST_START_GATE_HELPER";

fn pty_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .expect("fd test lock")
}

fn open_tty_fds() -> usize {
    gwt_core::fd_limit::open_tty_fd_count().expect("unix exposes an fd table")
}

/// Let background reaper threads finish before measuring the fd table.
fn settle() {
    thread::sleep(Duration::from_millis(300));
}

#[test]
fn start_gate_helper_process() {
    if std::env::var(HELPER_ROLE_ENV).ok().as_deref() != Some("1") {
        return;
    }
    match run_start_gate_from_env() {
        Ok(code) => std::process::exit(code),
        Err(_) => std::process::exit(90),
    }
}

fn gate_program() -> (PathBuf, Vec<String>) {
    (
        std::env::current_exe().expect("test exe"),
        vec![
            "--exact".to_string(),
            "start_gate_helper_process".to_string(),
            "--nocapture".to_string(),
        ],
    )
}

fn gated_config(target: &str) -> SpawnConfig {
    let mut config = SpawnConfig {
        command: target.to_string(),
        args: vec![],
        cols: 80,
        rows: 24,
        env: HashMap::new(),
        remove_env: Vec::new(),
        cwd: None,
    };
    config
        .env
        .insert(HELPER_ROLE_ENV.to_string(), "1".to_string());
    config
}

#[test]
fn gated_target_missing_failure_cycles_do_not_leak_fds() {
    let _guard = pty_test_lock();
    settle();
    let baseline = open_tty_fds();
    let (program, prefix) = gate_program();
    for _ in 0..30 {
        let result = PtyHandle::spawn_pending(
            gated_config("/nonexistent/gwt-fd-test-missing-target"),
            program.clone(),
            prefix.clone(),
            "fd-test-nonce".to_string(),
        );
        assert!(result.is_err(), "missing target must fail the gate");
    }
    settle();
    assert_eq!(
        open_tty_fds(),
        baseline,
        "gate target-missing failures leaked PTY descriptors"
    );
}

#[test]
fn pending_pty_drop_cycles_do_not_leak_fds() {
    let _guard = pty_test_lock();
    settle();
    let baseline = open_tty_fds();
    let (program, prefix) = gate_program();
    for _ in 0..30 {
        let pending = PtyHandle::spawn_pending(
            gated_config("/usr/bin/true"),
            program.clone(),
            prefix.clone(),
            "fd-test-nonce".to_string(),
        )
        .expect("gate spawn");
        drop(pending);
    }
    settle();
    assert_eq!(
        open_tty_fds(),
        baseline,
        "dropping an unreleased pending PTY leaked descriptors"
    );
}
