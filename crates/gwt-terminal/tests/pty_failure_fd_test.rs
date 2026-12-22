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
    PtyHandle, TerminalError,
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

const EMFILE_HELPER_ENV: &str = "GWT_TERMINAL_FD_TEST_EMFILE_HELPER";

fn sleep_config() -> SpawnConfig {
    SpawnConfig {
        command: "/bin/sh".to_string(),
        args: vec!["-c".to_string(), "sleep 30".to_string()],
        cols: 80,
        rows: 24,
        env: HashMap::new(),
        remove_env: Vec::new(),
        cwd: None,
    }
}

/// A spawn failure only counts as descriptor exhaustion when its diagnostic
/// says so; a full host PTY pool or any other creation failure must not
/// satisfy the EMFILE test.
fn assert_fd_exhaustion(error: &TerminalError) {
    let TerminalError::PtyCreationFailed { reason } = error else {
        panic!("expected PtyCreationFailed, got: {error}");
    };
    assert!(
        reason.to_ascii_lowercase().contains("too many open files"),
        "spawn must fail with descriptor exhaustion (EMFILE), got: {reason}"
    );
}

/// Runs only as the re-executed child of
/// [`emfile_exhaustion_fails_cleanly_without_fd_growth`], under a tiny
/// RLIMIT_NOFILE imposed by the parent's shell. The verdict is based on
/// attempt counts, never on elapsed time.
#[test]
fn emfile_helper_process() {
    if std::env::var(EMFILE_HELPER_ENV).ok().as_deref() != Some("1") {
        return;
    }
    let baseline = open_tty_fds();
    let mut held: Vec<PtyHandle> = Vec::new();
    let mut exhausted = false;
    for _ in 0..128 {
        match PtyHandle::spawn(sleep_config()) {
            Ok(handle) => held.push(handle),
            Err(error) => {
                assert_fd_exhaustion(&error);
                exhausted = true;
                break;
            }
        }
    }
    assert!(
        exhausted && !held.is_empty(),
        "spawning must eventually fail once the descriptor table is full"
    );
    let at_exhaustion = open_tty_fds();
    // Every further attempt must surface the failure instead of spinning
    // or leaking a partially opened PTY.
    for _ in 0..10 {
        let error = PtyHandle::spawn(sleep_config())
            .err()
            .expect("spawn under exhaustion must keep failing");
        assert_fd_exhaustion(&error);
    }
    assert_eq!(
        open_tty_fds(),
        at_exhaustion,
        "failed spawns under exhaustion leaked descriptors"
    );
    drop(held);
    settle();
    assert_eq!(
        open_tty_fds(),
        baseline,
        "dropping the held PTYs must return the fd table to baseline"
    );
    let recovered = PtyHandle::spawn(sleep_config()).expect("spawn recovers once fds are freed");
    drop(recovered);
}

/// Issue #8128: with the descriptor table exhausted, PTY spawn degrades to
/// a surfaced error: attempts keep failing, the tty count does not grow,
/// and freeing the held PTYs restores the baseline.
#[allow(
    clippy::disallowed_methods,
    reason = "the EMFILE harness must re-execute this exact integration-test binary under a lowered RLIMIT_NOFILE"
)]
#[test]
fn emfile_exhaustion_fails_cleanly_without_fd_growth() {
    let _guard = pty_test_lock();
    let exe = std::env::current_exe().expect("test exe");
    // The executable is passed as "$1" so no path is ever spliced into the
    // script text; "emfile-helper" is the shell's argv0.
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"ulimit -n 96 && exec "$1" --exact emfile_helper_process --nocapture"#)
        .arg("emfile-helper")
        .arg(&exe)
        .env(EMFILE_HELPER_ENV, "1")
        .output()
        .expect("run the emfile helper process");
    assert!(
        output.status.success(),
        "emfile helper failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
