//! Issue #9051: a seat host keeps the PTY alive without its owner.
#![cfg(unix)]

use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use gwt_terminal::{
    pty::{PtySpawn, SpawnConfig},
    seat_host::{
        end_unusable_seat, forget_lost_seat, protocol::LAUNCH_REPLY_PREFIX, recorded_seats,
        run_from_stdin, SeatHostConnection, SeatHostLaunch, SeatRecord, SEAT_HOST_ARG,
    },
    Pane, PaneStatus, PtyHandle,
};

/// Bounds a hang. No verdict depends on how long anything takes.
const GUARD: Duration = Duration::from_secs(60);

/// Runs only in the process a test launches as a seat host.
#[test]
fn seat_host_process() {
    if std::env::args().any(|arg| arg == SEAT_HOST_ARG) {
        std::process::exit(i32::from(run_from_stdin().is_err()));
    }
}

fn launch(dir: &Path, orphan_grace: Option<Duration>) -> SeatHostLaunch {
    SeatHostLaunch {
        program: std::env::current_exe().expect("test executable"),
        args: ["seat_host_process", "--exact", "--nocapture", SEAT_HOST_ARG]
            .map(str::to_string)
            .to_vec(),
        dir: dir.join("seat"),
        seat_id: "seat-1".into(),
        labels: [("session".to_string(), "session-1".to_string())].into(),
        orphan_grace,
    }
}

fn shell(script: &str) -> SpawnConfig {
    SpawnConfig {
        command: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cols: 80,
        rows: 24,
        env: HashMap::new(),
        remove_env: Vec::new(),
        cwd: None,
    }
}

fn hosted(dir: &Path, script: &str, orphan_grace: Option<Duration>) -> PtySpawn {
    PtySpawn {
        config: shell(script),
        seat_host: Some(launch(dir, orphan_grace)),
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    // test-hygiene: allow-wall-clock-deadline Bounds an observable process transition; success is the transition itself.
    let deadline = Instant::now() + GUARD;
    while !done() {
        // test-hygiene: allow-wall-clock-deadline Bounds an observable process transition; success is the transition itself.
        assert!(Instant::now() < deadline, "timed out: {what}");
        // test-hygiene: allow-short-duration Polling interval, not an assertion premise.
        thread::sleep(Duration::from_millis(10));
    }
}

fn is_running(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        return !stat
            .rsplit(')')
            .next()
            .unwrap()
            .trim_start()
            .starts_with('Z');
    }
    // SAFETY: signal 0 only checks for the process.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// Feed the pane from its reader until the screen shows `text`.
fn read_until(pane: &mut Pane, reader: &mut dyn Read, text: &str) {
    let mut buffer = [0u8; 4096];
    while !pane.screen().contents().contains(text) {
        let read = reader.read(&mut buffer).expect("read seat output");
        assert_ne!(
            read,
            0,
            "output ended before {text:?}: {}",
            pane.screen().contents()
        );
        pane.process_owner_output(&buffer[..read]);
    }
}

/// A launch that was given up is reported as failed, and another one may take
/// its place, so the agent it still starts must not work unseen.
#[test]
fn a_seat_that_starts_after_its_launch_was_given_up_is_ended() {
    let dir = tempfile::tempdir().unwrap();
    let gate = dir.path().join("gate");
    let answer = dir.path().join("answer");
    let mut late = launch(dir.path(), None);
    let mut args = vec![
        "-c".to_string(),
        "until [ -e \"$0\" ]; do sleep 0.05; done; answer=$1; shift; \"$@\" | tee \"$answer\""
            .to_string(),
        gate.display().to_string(),
        answer.display().to_string(),
        late.program.display().to_string(),
    ];
    args.append(&mut late.args);
    late.args = args;
    late.program = "/bin/sh".into();
    let given_up = SeatHostConnection::launch_within(
        &late,
        shell("exec sleep 600"),
        Duration::from_millis(200),
    );
    assert!(given_up.is_err());

    std::fs::write(&gate, "").unwrap();
    // The host names the agent it started. The agent itself can be ended
    // before it does anything a test could see.
    let mut child = None;
    wait_until("the seat starts", || {
        child = std::fs::read_to_string(&answer).ok().and_then(|text| {
            text.lines()
                .find_map(|line| line.split_once(LAUNCH_REPLY_PREFIX))
                .and_then(|(_, reply)| serde_json::from_str::<serde_json::Value>(reply).ok())
                .and_then(|reply| reply["child_pid"].as_u64())
                .map(|pid| u32::try_from(pid).unwrap())
        });
        child.is_some()
    });
    wait_until("the seat is ended", || !is_running(child.unwrap()));
    // Its host has nobody to keep the exit status for.
    wait_until("the host leaves nothing behind", || {
        SeatRecord::load(&dir.path().join("seat")).is_err()
    });
}

#[test]
fn a_hosted_seat_behaves_like_a_local_pty() {
    let dir = tempfile::tempdir().unwrap();
    let mut pane = Pane::new_with_spawn_config(
        "pane".into(),
        hosted(
            dir.path(),
            "IFS= read -r line; printf 'got:%s\\n' \"$line\"; stty size; exit 7",
            None,
        ),
    )
    .unwrap();
    let record = pane.pty().seat_record().expect("hosted seat").clone();
    assert_eq!(record.labels["session"], "session-1");
    assert_ne!(record.host_pid, std::process::id());
    assert_eq!(pane.pty().process_id(), Some(record.child_pid));

    let mut reader = pane.reader().unwrap();
    pane.resize(100, 30).unwrap();
    pane.write_input(b"hello\r").unwrap();
    read_until(&mut pane, &mut *reader, "got:hello");
    read_until(&mut pane, &mut *reader, "30 100");
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).expect("output ends");
    pane.pty().wait().unwrap();
    assert_eq!(*pane.check_status().unwrap(), PaneStatus::Completed(1));
    assert_eq!(pane.last_exit().unwrap().exit_code, 7);

    drop((reader, pane));
    wait_until("the host ends after its owner released the seat", || {
        !is_running(record.host_pid)
    });
    assert!(
        !dir.path().join("seat").exists(),
        "an ended seat leaves nothing behind"
    );
}

#[test]
fn a_seat_survives_its_owner_and_is_adopted_with_its_screen() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = Pane::new_with_spawn_config(
        "first".into(),
        hosted(
            dir.path(),
            "printf '\\033[?2004hbefore\\n'; IFS= read -r a; printf 'away:%s\\n' \"$a\"; \
             IFS= read -r b; printf 'back:%s\\n' \"$b\"; sleep 300",
            None,
        ),
    )
    .unwrap();
    let mut reader = first.reader().unwrap();
    read_until(&mut first, &mut *reader, "before");
    let record = first.pty().seat_record().unwrap().clone();
    assert!(first.pty().note_seat("old".into()).unwrap());
    assert!(first.pty().note_seat("for the next owner".into()).unwrap());
    // The agent goes on while no owner is connected.
    first.write_input(b"1\r").unwrap();
    assert!(first.pty().leave_seat_running());
    drop((reader, first));

    let seat = dir.path().join("seat");
    assert_eq!(SeatRecord::load(&seat).unwrap(), record);
    let connection = SeatHostConnection::attach(&seat).unwrap();
    assert_eq!(connection.note(), Some("for the next owner"));
    let mut second = Pane::over_seat_host("second".into(), connection).unwrap();
    assert_eq!(second.pty().process_id(), Some(record.child_pid));
    let mut reader = second.reader().unwrap();
    read_until(&mut second, &mut *reader, "away:1");
    assert!(second.screen().contents().contains("before"));
    assert!(
        second.bracketed_paste_enabled(),
        "terminal modes are part of the screen"
    );
    second.write_input(b"2\r").unwrap();
    read_until(&mut second, &mut *reader, "back:2");

    // An owner that does not leave the seat running ends it.
    assert!(second
        .pty()
        .terminate_and_wait_for_tree(Duration::from_secs(10))
        .unwrap());
    drop((reader, second));
    wait_until("host ends", || !is_running(record.host_pid));
    assert!(!is_running(record.child_pid));
}

/// Notes are not acknowledged, so a busy host may not have read them yet when
/// their owner leaves and the next one arrives.
#[test]
fn the_next_owner_receives_a_note_the_host_had_not_read_yet() {
    let dir = tempfile::tempdir().unwrap();
    let first = PtyHandle::spawn(hosted(dir.path(), "sleep 300", None)).unwrap();
    let host_pid = first.seat_record().unwrap().host_pid as i32;
    // SAFETY: the PID is this test's own seat host.
    unsafe { libc::kill(host_pid, libc::SIGSTOP) };
    for _ in 0..200 {
        assert!(first.note_seat("old".into()).unwrap());
    }
    assert!(first.note_seat("last".into()).unwrap());
    assert!(first.leave_seat_running());
    drop(first);
    let resume = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        // SAFETY: as above.
        unsafe { libc::kill(host_pid, libc::SIGCONT) };
    });

    let connection = SeatHostConnection::attach(&dir.path().join("seat")).unwrap();
    assert_eq!(connection.note(), Some("last"));
    resume.join().unwrap();
    connection.end().unwrap();
    wait_until("host ends", || !is_running(host_pid as u32));
}

#[test]
fn a_seat_without_an_owner_ends_after_its_grace() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyHandle::spawn(hosted(
        dir.path(),
        "sleep 300 & sleep 300",
        Some(Duration::from_millis(200)),
    ))
    .unwrap();
    let record = pty.seat_record().unwrap().clone();
    thread::sleep(Duration::from_millis(600));
    assert!(
        is_running(record.child_pid),
        "an owned seat has no deadline"
    );
    pty.leave_seat_running();
    drop(pty);
    wait_until("orphan ends", || !is_running(record.host_pid));
    assert!(!is_running(record.child_pid));
}

#[test]
fn only_the_record_of_a_lost_host_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let pane =
        Pane::new_with_spawn_config("lost".into(), hosted(dir.path(), "sleep 300", None)).unwrap();
    let [(seat, record)] = recorded_seats(dir.path()).try_into().unwrap();
    assert_eq!(Some(&record), pane.pty().seat_record());
    assert!(!forget_lost_seat(&seat, &record));
    // SAFETY: the PID is this test's own seat host.
    unsafe { libc::kill(record.host_pid as i32, libc::SIGKILL) };
    // The host's threads may still be closing its socket.
    wait_until("host ends", || forget_lost_seat(&seat, &record));
    assert!(!seat.exists());
}

#[test]
fn a_seat_whose_host_does_not_answer_can_be_ended() {
    let dir = tempfile::tempdir().unwrap();
    // The descendant ignores the hangup that closing the PTY causes.
    let script = "trap '' HUP; sleep 300 & wait";
    let pane =
        Pane::new_with_spawn_config("stuck".into(), hosted(dir.path(), script, None)).unwrap();
    let [(seat, record)] = recorded_seats(dir.path()).try_into().unwrap();
    // SAFETY: the PID is this test's own seat host.
    unsafe { libc::kill(record.host_pid as i32, libc::SIGSTOP) };
    let mut other = record.clone();
    other.host_pid = std::process::id();
    assert!(end_unusable_seat(&seat, &other).is_err());
    assert!(is_running(record.child_pid));
    end_unusable_seat(&seat, &record).unwrap();
    assert!(!is_running(record.child_pid));
    assert!(!seat.exists());
    drop(pane);
}

#[test]
fn losing_the_host_ends_the_seat_instead_of_reporting_it_running() {
    let dir = tempfile::tempdir().unwrap();
    // The descendant ignores the hangup that closing the PTY causes.
    let pty = PtyHandle::spawn(hosted(dir.path(), "trap '' HUP; sleep 300 & wait", None)).unwrap();
    let record = pty.seat_record().unwrap().clone();
    let mut reader = pty.reader().unwrap();
    // SAFETY: the host is this test's own process.
    unsafe { libc::kill(record.host_pid as i32, libc::SIGKILL) };
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).expect("output ends");
    assert_eq!(pty.wait().unwrap().signal(), Some("seat host lost"));
    assert!(!is_running(record.child_pid));
}

#[test]
fn a_command_that_cannot_start_reports_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let mut spawn = hosted(dir.path(), "", None);
    spawn.config.command = "/nonexistent/agent".into();
    let attempted = std::cell::Cell::new(false);
    let error = PtyHandle::spawn_with_attempt_observer(spawn, || attempted.set(true))
        .err()
        .expect("launch fails");
    assert!(!attempted.get(), "resolution fails before a spawn attempt");
    assert!(error.to_string().contains("does not exist"), "{error}");
    assert!(!dir.path().join("seat").exists());
}

#[test]
fn an_unavailable_host_falls_back_to_a_local_pty() {
    let dir = tempfile::tempdir().unwrap();
    let mut spawn = hosted(dir.path(), "exit 3", None);
    spawn.seat_host.as_mut().unwrap().program = PathBuf::from("/nonexistent/gwtd");
    let attempts = std::cell::Cell::new(0);
    let pty =
        PtyHandle::spawn_with_attempt_observer(spawn, || attempts.set(attempts.get() + 1)).unwrap();
    assert_eq!(attempts.get(), 1);
    assert!(pty.seat_record().is_none());
    assert!(!pty.leave_seat_running());
    let mut reader = pty.reader().unwrap();
    let mut rest = Vec::new();
    let _ = reader.read_to_end(&mut rest);
    assert_eq!(pty.wait().unwrap().exit_code(), 3);
}

#[test]
fn another_token_is_refused_and_leaves_the_seat_alone() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyHandle::spawn(hosted(dir.path(), "sleep 300", None)).unwrap();
    let mut record = pty.seat_record().unwrap().clone();
    record.token = "0".repeat(record.token.len());
    let forged = dir.path().join("forged");
    std::fs::create_dir(&forged).unwrap();
    std::fs::write(
        forged.join(SeatRecord::FILE_NAME),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    let error = SeatHostConnection::attach(&forged)
        .err()
        .expect("refused")
        .to_string();
    assert!(error.contains("token"), "{error}");
    assert!(is_running(record.child_pid));
}

#[test]
fn terminal_queries_are_answered_while_no_owner_reads() {
    let dir = tempfile::tempdir().unwrap();
    let answer = dir.path().join("answer");
    let pty = PtyHandle::spawn(hosted(
        dir.path(),
        &format!(
            "stty raw -echo; printf 'ab\\033[6n'; head -c 6 > '{0}.tmp'; mv '{0}.tmp' '{0}'; sleep 300",
            answer.display()
        ),
        None,
    ))
    .unwrap();
    wait_until("the query is answered", || answer.exists());
    assert_eq!(std::fs::read(&answer).unwrap(), b"\x1b[1;3R");
    drop(pty);
}

#[test]
fn a_stuck_owner_does_not_stop_the_seat_and_resumes_from_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    let done = dir.path().join("done");
    // Far more than one reader may leave queued.
    let mut pane = Pane::new_with_spawn_config(
        "pane".into(),
        hosted(
            dir.path(),
            &format!(
                "i=0; while [ $i -lt 200 ]; do head -c 65536 /dev/zero | tr '\\0' x; i=$((i+1)); done; \
                 printf '\\nlast line\\n'; touch '{}'; sleep 300",
                done.display()
            ),
            None,
        ),
    )
    .unwrap();
    let mut reader = pane.reader().unwrap();
    wait_until("the seat goes on without its reader", || done.exists());
    read_until(&mut pane, &mut *reader, "last line");
}

#[test]
fn attached_output_is_lossless() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyHandle::spawn(hosted(
        dir.path(),
        "i=0; while [ $i -lt 20000 ]; do echo \"line $i\"; i=$((i+1)); done",
        None,
    ))
    .unwrap();
    let mut output = String::new();
    pty.reader().unwrap().read_to_string(&mut output).unwrap();
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(lines.len(), 20000);
    assert!(lines
        .iter()
        .enumerate()
        .all(|(index, line)| *line == format!("line {index}")));
}

#[test]
fn a_gated_launch_is_released_inside_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    let pending = PtyHandle::spawn_pending(
        hosted(
            dir.path(),
            &format!("touch '{}'; sleep 300", started.display()),
            None,
        ),
        std::env::current_exe().unwrap(),
        ["start_gate_process", "--exact", "--nocapture"]
            .map(str::to_string)
            .to_vec(),
        "nonce",
    )
    .unwrap();
    thread::sleep(Duration::from_millis(200));
    assert!(!started.exists(), "the target waits for its release");
    let gate_pid = pending.process_id();
    let pty = pending.release().unwrap();
    wait_until("the target runs", || started.exists());
    assert_eq!(pty.process_id(), gate_pid);
}

#[test]
fn start_gate_process() {
    if std::env::var_os("GWT_INTERNAL_PTY_GATE_ENDPOINT").is_some() {
        std::process::exit(gwt_terminal::pty::run_start_gate_from_env().unwrap_or(90));
    }
}

#[test]
fn waiting_for_exit_leaves_the_seat_controllable() {
    let dir = tempfile::tempdir().unwrap();
    let pty = Arc::new(PtyHandle::spawn(hosted(dir.path(), "sleep 300", None)).unwrap());
    let waited = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (pty, waited) = (Arc::clone(&pty), Arc::clone(&waited));
        thread::spawn(move || {
            let status = pty.wait().unwrap();
            waited.store(true, Ordering::Release);
            status
        })
    };
    pty.resize(90, 40).unwrap();
    assert!(pty.try_wait().unwrap().is_none());
    assert!(!waited.load(Ordering::Acquire));
    pty.kill().unwrap();
    assert!(waiter.join().unwrap().signal().is_some());
}

#[test]
fn an_owner_that_ends_right_after_a_kill_leaves_no_host() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyHandle::spawn(hosted(dir.path(), "sleep 300", None)).unwrap();
    let record = pty.seat_record().unwrap().clone();
    pty.kill().unwrap();
    // A process that exits here runs no destructor that could release the
    // seat. Its connections just close.
    pty.leave_seat_running();
    drop(pty);
    wait_until("host ends", || !is_running(record.host_pid));
}
