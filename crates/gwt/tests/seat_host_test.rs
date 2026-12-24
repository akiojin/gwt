//! Issue #9051: the shipped gwtd hosts a gated agent launch in its own process.
#![cfg(unix)]

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gwt::{pty_start_gate::PTY_START_GATE_ARG, seat_host::SEAT_HOST_ARG};
use gwt_terminal::{
    pty::{ProcessPolicy, ProcessPriority, PtySpawn, SpawnConfig},
    seat_host::SeatHostLaunch,
};

#[test]
fn gwtd_hosts_a_gated_agent_until_its_owner_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let gwtd = PathBuf::from(env!("CARGO_BIN_EXE_gwtd"));
    let seat_dir = dir.path().join("seat");
    let mut pane = gwt::project_runtime::spawn_unbound_pane(
        "hosted",
        PtySpawn {
            config: SpawnConfig {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "echo \"nice $(nice)\"; exec sleep 300".into()],
                cols: 80,
                rows: 24,
                env: Default::default(),
                remove_env: Vec::new(),
                cwd: Some(dir.path().to_path_buf()),
            },
            seat_host: Some(SeatHostLaunch {
                program: gwtd.clone(),
                args: vec![SEAT_HOST_ARG.to_string()],
                dir: seat_dir.clone(),
                seat_id: "seat".into(),
                labels: Default::default(),
                orphan_grace: None,
            }),
        },
        Some((
            ProcessPolicy {
                priority: ProcessPriority::BelowNormal,
                cpu_limit_percent: None,
            },
            gwtd,
            vec![PTY_START_GATE_ARG.to_string()],
        )),
        1,
        None,
        false,
    )
    .expect("launch through the seat host");
    assert!(pane.pty().seat_record().is_some(), "hosted by gwtd");

    let mut reader = pane.reader().unwrap();
    let expected = format!("nice {}", ProcessPriority::BelowNormal.unix_nice());
    let mut buffer = [0u8; 4096];
    while !pane.screen().contents().contains(&expected) {
        let read = reader.read(&mut buffer).unwrap();
        assert_ne!(read, 0, "{}", pane.screen().contents());
        pane.process_owner_output(&buffer[..read]);
    }

    assert!(pane
        .pty()
        .terminate_and_wait_for_tree(Duration::from_secs(10))
        .unwrap());
    drop((reader, pane));
    // The host removes its directory as its last step.
    // test-hygiene: allow-wall-clock-deadline Bounds an observable process transition; success is the transition itself.
    let deadline = Instant::now() + Duration::from_secs(60);
    while seat_dir.exists() {
        // test-hygiene: allow-wall-clock-deadline Bounds an observable process transition; success is the transition itself.
        assert!(Instant::now() < deadline, "the seat host remains");
        // test-hygiene: allow-short-duration Polling interval, not an assertion premise.
        std::thread::sleep(Duration::from_millis(20));
    }
}
