//! Lifecycle tests: dropping a PtyHandle must kill the child process.

#![cfg(unix)]

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gwt_terminal::{
    pty::{PtyHandle, SpawnConfig},
    Pane,
};

fn sleep_config(secs: &str) -> SpawnConfig {
    SpawnConfig {
        command: "/bin/sleep".to_string(),
        args: vec![secs.to_string()],
        cols: 80,
        rows: 24,
        env: HashMap::new(),
        remove_env: Vec::new(),
        cwd: None,
    }
}

/// How long the sleeper would live if nothing killed it. Longer than
/// `HANG_GUARD`, so the child can only be gone because the drop killed it.
const SLEEPER_SECS: &str = "3600";

fn wait_for_exit(pid: u32) -> bool {
    // test-hygiene: allow-wall-clock-deadline HANG_GUARD only bounds a child the drop did not kill; the sleeper outlives it, so only the observed exit passes.
    let deadline = Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
    // test-hygiene: allow-wall-clock-deadline Reads the hang guard declared above.
    while Instant::now() < deadline {
        if !is_alive(pid) {
            return true;
        }
        // test-hygiene: allow-short-duration polling interval inside a deadline loop; the bound is the deadline, not this sleep
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn is_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[test]
fn dropping_pty_handle_terminates_child() {
    let handle = PtyHandle::spawn(sleep_config(SLEEPER_SECS)).expect("spawn failed");
    let pid = handle.process_id().expect("process_id unavailable");
    assert!(is_alive(pid), "Child {pid} should be alive before drop");

    drop(handle);

    assert!(
        wait_for_exit(pid),
        "Child {pid} should be terminated by dropping PtyHandle"
    );
}

#[test]
fn dropping_pane_terminates_child() {
    let pane = Pane::new(
        "lifecycle-pane".to_string(),
        "/bin/sleep".to_string(),
        vec![SLEEPER_SECS.to_string()],
        80,
        24,
        HashMap::new(),
        None,
    )
    .expect("pane creation failed");

    let pid = pane.pty().process_id().expect("process_id unavailable");
    assert!(is_alive(pid), "Child {pid} should be alive before drop");

    drop(pane);

    assert!(
        wait_for_exit(pid),
        "Child {pid} should be terminated by dropping Pane"
    );
}
