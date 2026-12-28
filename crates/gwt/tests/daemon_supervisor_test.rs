//! Issue #3633: production must own a subject that starts the runtime daemon.
//!
//! Before this suite the only caller that ever reached `serve_blocking` was a
//! human typing `gwtd daemon start`. Every production caller that resolved
//! `DaemonBootstrapAction::Spawn` declined to spawn, so `daemon.subscribe`
//! and Issues control lane were permanently unavailable while the
//! monitor still reported a healthy snapshot.

#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use gwt::daemon_supervisor::{
    daemon_spawn_request, daemon_stderr_log_path, DaemonEnsureInputs, DaemonEnsureOutcome,
    DaemonSpawnContext, DaemonSupervisor,
};
use gwt_core::daemon::{
    persist_endpoint, DaemonEndpoint, RuntimeScope, RuntimeTarget, DAEMON_PROTOCOL_VERSION,
};
use gwt_core::process::{resolved_command, ProcessPlanRequest};
use tempfile::TempDir;

fn spawn_stand_in(program: &str, args: &[&str]) -> std::io::Result<Child> {
    resolved_command(ProcessPlanRequest::new(program).args(args))
        .map_err(|error| std::io::Error::other(error.to_string()))?
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// A stand-in daemon: a child that stays alive until it is killed, so the
/// supervisor's "one child per scope" bookkeeping can be exercised without
/// building or binding a real IPC server.
fn spawn_long_lived_child(_context: &DaemonSpawnContext<'_>) -> std::io::Result<Child> {
    spawn_stand_in("sleep", &["30"])
}

fn spawn_immediately_exiting_child(_context: &DaemonSpawnContext<'_>) -> std::io::Result<Child> {
    spawn_stand_in("true", &[])
}

fn counting_supervisor(
    calls: Arc<AtomicUsize>,
    inner: fn(&DaemonSpawnContext<'_>) -> std::io::Result<Child>,
) -> DaemonSupervisor {
    DaemonSupervisor::with_spawner(move |context| {
        calls.fetch_add(1, Ordering::SeqCst);
        inner(context)
    })
}

fn always_alive(_pid: u32) -> bool {
    true
}

fn seed_live_endpoint(gwt_home: &Path, project_root: &Path, pid: u32) -> RuntimeScope {
    let scope = RuntimeScope::from_project_root(project_root, RuntimeTarget::Host).expect("scope");
    let mut endpoint = DaemonEndpoint::new(
        scope.clone(),
        pid,
        gwt_home.join("daemon.sock").display().to_string(),
        "auth-token".to_string(),
        // Issue #4038 (AC-6): a daemon of another version is retired, so a
        // reusable fixture endpoint must report this build's version.
        env!("CARGO_PKG_VERSION").to_string(),
    );
    endpoint.project_transport_url = Some("http://127.0.0.1:1".into());
    persist_endpoint(&scope.endpoint_path(gwt_home), &endpoint).expect("persist endpoint");
    scope
}

struct Fixture {
    _temp: TempDir,
    gwt_home: PathBuf,
    project_root: PathBuf,
}

fn fixture() -> Fixture {
    let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
    let gwt_home = temp.path().join("gwt-home");
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&gwt_home).expect("gwt home");
    std::fs::create_dir_all(&project_root).expect("project root");
    Fixture {
        _temp: temp,
        gwt_home,
        project_root,
    }
}

/// AC-1: an empty endpoint slot is the signal that nobody is serving the
/// runtime daemon. Production has to answer it by starting one.
#[test]
fn ensure_running_starts_a_daemon_when_no_endpoint_is_published() {
    let fixture = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);

    let outcome = supervisor
        .ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        )
        .expect("ensure running");

    assert!(
        matches!(outcome, DaemonEnsureOutcome::Spawned { pid } if pid > 0),
        "an empty endpoint slot must start a daemon, got {outcome:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

/// A daemon that already owns the endpoint must never be duplicated: two
/// drivers on one project is Issues duplicate-launch trap.
#[test]
fn ensure_running_reuses_a_live_daemon_endpoint_instead_of_spawning() {
    let fixture = fixture();
    seed_live_endpoint(&fixture.gwt_home, &fixture.project_root, std::process::id());
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);

    let outcome = supervisor
        .ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        )
        .expect("ensure running");

    assert_eq!(
        outcome,
        DaemonEnsureOutcome::AlreadyRunning {
            pid: std::process::id()
        }
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no second daemon may start"
    );
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

/// The project authority may live in another worktree's endpoint slot.
#[test]
fn ensure_running_reuses_the_project_authority_before_its_local_endpoint() {
    let fixture = fixture();
    let caller_scope = RuntimeScope::from_project_root(&fixture.project_root, RuntimeTarget::Host)
        .expect("caller scope");
    let owner_scope = RuntimeScope::new(
        caller_scope.repo_hash.clone(),
        "owner-worktree",
        fixture.project_root.join("owner"),
        RuntimeTarget::Host,
    )
    .expect("owner scope");
    let mut owner = DaemonEndpoint::new(
        owner_scope.clone(),
        std::process::id(),
        fixture.gwt_home.join("owner.sock").display().to_string(),
        "owner-token".into(),
        env!("CARGO_PKG_VERSION").into(),
    );
    owner.project_transport_url = Some("http://127.0.0.1:1".into());
    persist_endpoint(&owner_scope.endpoint_path(&fixture.gwt_home), &owner).unwrap();
    let prefs_path = fixture
        .gwt_home
        .join("projects")
        .join(&caller_scope.repo_hash)
        .join("project-state/issue-monitor.json");
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).unwrap();
    let (_, _lease) = gwt::establish_scheduler_authority_fence(
        &prefs_path,
        &gwt::SchedulerAuthorityFence::current_process(),
        always_alive,
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);
    let result = supervisor.ensure_running_with(
        &fixture.project_root,
        DaemonEnsureInputs {
            gwt_home: fixture.gwt_home.clone(),
            is_process_alive: &always_alive,
            expected_daemon_version: env!("CARGO_PKG_VERSION"),
            retire_stale_daemon: &|_, _| {},
        },
    );
    supervisor.shutdown();
    supervisor.cleanup_test_children();
    assert_eq!(
        result.unwrap(),
        DaemonEnsureOutcome::AlreadyRunning { pid: owner.pid }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// A persisted v2 PID can belong to an unrelated process after the daemon exits.
#[test]
fn free_v2_authority_lease_recovers_without_retiring_a_reused_pid() {
    let fixture = fixture();
    let scope = seed_live_endpoint(&fixture.gwt_home, &fixture.project_root, std::process::id());
    let prefs_path = fixture
        .gwt_home
        .join("projects")
        .join(&scope.repo_hash)
        .join("project-state/issue-monitor.json");
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).unwrap();
    gwt::persist_scheduler_authority_fence(
        &prefs_path,
        &gwt::SchedulerAuthorityFence::current_process(),
    )
    .unwrap();
    let fence_path = gwt::scheduler_authority_fence_path(&prefs_path);
    let original_fence = std::fs::read(&fence_path).unwrap();
    let original_prefs = std::fs::read(&prefs_path).unwrap();

    for descriptor_present in [true, false] {
        if !descriptor_present {
            std::fs::remove_file(scope.endpoint_path(&fixture.gwt_home)).unwrap();
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let retire_calls = AtomicUsize::new(0);
        let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);
        let result = supervisor.ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: "next-version",
                retire_stale_daemon: &|_, _| {
                    retire_calls.fetch_add(1, Ordering::SeqCst);
                },
            },
        );
        supervisor.shutdown();
        supervisor.cleanup_test_children();
        assert_eq!(
            retire_calls.load(Ordering::SeqCst),
            0,
            "a free v2 lease cannot authorize retiring the fence PID"
        );
        assert!(
            matches!(result, Ok(DaemonEnsureOutcome::Spawned { .. })),
            "stale v2 authority must recover even without its descriptor: {result:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&fence_path).unwrap(), original_fence);
        assert_eq!(std::fs::read(&prefs_path).unwrap(), original_prefs);
    }
}

#[test]
fn held_lease_with_stale_descriptor_cannot_retire_an_unverified_pid() {
    let fixture = fixture();
    let scope = seed_live_endpoint(&fixture.gwt_home, &fixture.project_root, std::process::id());
    let prefs_path = fixture
        .gwt_home
        .join("projects")
        .join(&scope.repo_hash)
        .join("project-state/issue-monitor.json");
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).unwrap();
    let (_, _new_owner_lease) = gwt::establish_scheduler_authority_fence(
        &prefs_path,
        &gwt::SchedulerAuthorityFence::current_process(),
        always_alive,
    )
    .unwrap();
    // A new starter holds the lease, while the old process's fence and
    // descriptor still name a PID now reused by an unrelated process.
    gwt::persist_scheduler_authority_fence(
        &prefs_path,
        &gwt::SchedulerAuthorityFence::current_process(),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let retired = AtomicUsize::new(0);
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);
    let result = supervisor.ensure_running_with(
        &fixture.project_root,
        DaemonEnsureInputs {
            gwt_home: fixture.gwt_home.clone(),
            is_process_alive: &always_alive,
            expected_daemon_version: "next-version",
            retire_stale_daemon: &|_, _| {
                retired.fetch_add(1, Ordering::SeqCst);
            },
        },
    );
    supervisor.shutdown();
    supervisor.cleanup_test_children();
    assert_eq!(
        retired.load(Ordering::SeqCst),
        0,
        "lease contention does not authenticate the stale PID"
    );
    assert!(
        result.is_err(),
        "unreachable stale candidate must fail closed: {result:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn a_queued_ensure_cannot_spawn_after_shutdown() {
    let fixture = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = Arc::new(counting_supervisor(
        Arc::clone(&calls),
        spawn_long_lived_child,
    ));
    let reservation = supervisor
        .reserve_ensure(&fixture.project_root)
        .unwrap()
        .unwrap();
    assert!(supervisor
        .reserve_ensure(&fixture.project_root)
        .unwrap()
        .is_none());
    let worker = Arc::clone(&supervisor);
    let queued = move || {
        let _reservation = reservation;
        worker.ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        )
    };
    supervisor.shutdown();
    supervisor.cleanup_test_children();
    let result = queued();
    supervisor.shutdown();
    supervisor.cleanup_test_children();
    assert!(
        result.is_err(),
        "shutdown must reject queued ensure: {result:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn shutdown_during_retirement_authentication_prevents_termination() {
    use std::io::{BufRead, Write};
    let fixture = fixture();
    let scope = seed_live_endpoint(&fixture.gwt_home, &fixture.project_root, std::process::id());
    let listener = std::os::unix::net::UnixListener::bind(
        gwt_core::test_support::checked_socket_path(&fixture.gwt_home.join("daemon.sock")),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let retired = AtomicUsize::new(0);
    let supervisor = Arc::new(counting_supervisor(
        Arc::clone(&calls),
        spawn_long_lived_child,
    ));
    let stopping = Arc::clone(&supervisor);
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let request: gwt_core::daemon::IpcHandshakeRequest = serde_json::from_str(&line).unwrap();
        assert_eq!(request.scope, scope);
        assert_eq!(request.auth_token, "auth-token");
        stopping.shutdown();
        writeln!(
            stream,
            "{}",
            serde_json::to_string(&gwt_core::daemon::IpcHandshakeResponse {
                protocol_version: request.protocol_version,
                daemon_version: env!("CARGO_PKG_VERSION").into(),
                accepted: true,
                rejection_reason: None,
            })
            .unwrap()
        )
        .unwrap();
    });
    let result = supervisor.ensure_running_with(
        &fixture.project_root,
        DaemonEnsureInputs {
            gwt_home: fixture.gwt_home.clone(),
            is_process_alive: &always_alive,
            expected_daemon_version: "next-version",
            retire_stale_daemon: &|_, _| {
                retired.fetch_add(1, Ordering::SeqCst);
            },
        },
    );
    server.join().unwrap();
    assert!(result
        .unwrap_err()
        .contains("shut down during retirement verification"));
    assert_eq!(retired.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn a_contended_prefs_lock_bounds_the_supervisor_authority_probe() {
    let fixture = fixture();
    let scope = seed_live_endpoint(&fixture.gwt_home, &fixture.project_root, std::process::id());
    let prefs_path = fixture
        .gwt_home
        .join("projects")
        .join(&scope.repo_hash)
        .join("project-state/issue-monitor.json");
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).unwrap();
    gwt::persist_scheduler_authority_fence(
        &prefs_path,
        &gwt::SchedulerAuthorityFence::current_process(),
    )
    .unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(prefs_path.with_extension("lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = Arc::new(counting_supervisor(
        Arc::clone(&calls),
        spawn_long_lived_child,
    ));
    let worker = Arc::clone(&supervisor);
    let (send, receive) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let result = worker.ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        );
        let _ = send.send(result);
    });
    // Safety ceiling only: the lock stays held until a bounded result arrives.
    // Always release it before joining, including the expected RED path.
    // test-hygiene: allow-wall-clock-deadline Hang guard only, as above.
    let result = receive.recv_timeout(gwt_core::deadline_budget::HANG_GUARD);
    fs2::FileExt::unlock(&lock).unwrap();
    thread.join().unwrap();
    supervisor.shutdown();
    supervisor.cleanup_test_children();
    assert!(
        matches!(result, Ok(Err(ref error)) if error.contains("deadline expired")),
        "probe must fail before the unrelated holder releases prefs.lock: {result:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// A daemon needs time between `fork` and publishing its endpoint. Without
/// in-flight tracking every tick during that window starts another daemon.
#[test]
fn ensure_running_does_not_start_a_second_daemon_while_the_first_is_still_starting() {
    let fixture = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);
    let inputs = || DaemonEnsureInputs {
        gwt_home: fixture.gwt_home.clone(),
        is_process_alive: &always_alive,
        expected_daemon_version: env!("CARGO_PKG_VERSION"),
        retire_stale_daemon: &|_, _| {},
    };

    let first = supervisor
        .ensure_running_with(&fixture.project_root, inputs())
        .expect("first ensure");
    let second = supervisor
        .ensure_running_with(&fixture.project_root, inputs())
        .expect("second ensure");

    let DaemonEnsureOutcome::Spawned { pid } = first else {
        panic!("first ensure must spawn, got {first:?}");
    };
    assert_eq!(second, DaemonEnsureOutcome::Starting { pid });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

#[test]
fn same_project_clones_share_one_starting_child() {
    let fixture = fixture();
    let sibling = fixture._temp.path().join("other-clone");
    std::fs::create_dir_all(&sibling).unwrap();
    for root in [&fixture.project_root, &sibling] {
        for args in [
            vec!["init", "--quiet"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.invalid/single-project.git",
            ],
        ] {
            let status =
                resolved_command(ProcessPlanRequest::new("git").args(args).current_dir(root))
                    .unwrap()
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .unwrap();
            assert!(status.success());
        }
    }
    let first_scope =
        RuntimeScope::from_project_root(&fixture.project_root, RuntimeTarget::Host).unwrap();
    let second_scope = RuntimeScope::from_project_root(&sibling, RuntimeTarget::Host).unwrap();
    assert_eq!(first_scope.repo_hash, second_scope.repo_hash);
    assert_ne!(first_scope.worktree_hash, second_scope.worktree_hash);
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);
    let inputs = || DaemonEnsureInputs {
        gwt_home: fixture.gwt_home.clone(),
        is_process_alive: &always_alive,
        expected_daemon_version: env!("CARGO_PKG_VERSION"),
        retire_stale_daemon: &|_, _| {},
    };
    let first = supervisor.ensure_running_with(&fixture.project_root, inputs());
    let second = supervisor.ensure_running_with(&sibling, inputs());
    supervisor.shutdown();
    supervisor.cleanup_test_children();
    let DaemonEnsureOutcome::Spawned { pid } = first.unwrap() else {
        panic!("first clone must start the owner")
    };
    assert_eq!(second.unwrap(), DaemonEnsureOutcome::Starting { pid });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// AC-2: a daemon that crashed or exited must be replaced without operator
/// action. The supervisor recognises its own dead child and starts a new one.
#[test]
fn ensure_running_replaces_a_daemon_that_exited() {
    let fixture = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_immediately_exiting_child);
    let inputs = || DaemonEnsureInputs {
        gwt_home: fixture.gwt_home.clone(),
        is_process_alive: &always_alive,
        expected_daemon_version: env!("CARGO_PKG_VERSION"),
        retire_stale_daemon: &|_, _| {},
    };

    let first = supervisor
        .ensure_running_with(&fixture.project_root, inputs())
        .expect("first ensure");
    assert!(matches!(first, DaemonEnsureOutcome::Spawned { .. }));

    // The supervisor must reap its exited child instead of leaving a zombie.
    gwt_core::test_support::wait_until("the supervisor reaped its exited child", || {
        !supervisor.has_live_child_for(&fixture.project_root, &fixture.gwt_home)
    });

    let second = supervisor
        .ensure_running_with(&fixture.project_root, inputs())
        .expect("second ensure");
    assert!(
        matches!(second, DaemonEnsureOutcome::Spawned { .. }),
        "an exited daemon must be replaced, got {second:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

/// A daemon that nobody can attach to ends right after it started. Starting
/// the next one at every pass never helped and never stopped.
#[test]
fn a_daemon_that_keeps_ending_early_is_not_started_at_every_pass() {
    let fixture = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_immediately_exiting_child);
    let ensure = || {
        let outcome = supervisor
            .ensure_running_with(
                &fixture.project_root,
                DaemonEnsureInputs {
                    gwt_home: fixture.gwt_home.clone(),
                    is_process_alive: &always_alive,
                    expected_daemon_version: env!("CARGO_PKG_VERSION"),
                    retire_stale_daemon: &|_, _| {},
                },
            )
            .expect("ensure");
        gwt_core::test_support::wait_until("the supervisor reaped its exited child", || {
            !supervisor.has_live_child_for(&fixture.project_root, &fixture.gwt_home)
        });
        outcome
    };
    for _ in 0..3 {
        assert!(matches!(ensure(), DaemonEnsureOutcome::Spawned { .. }));
    }
    for _ in 0..3 {
        assert!(matches!(ensure(), DaemonEnsureOutcome::Paused { .. }));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

/// A stale endpoint left by a dead daemon must not be mistaken for a live one.
#[test]
fn ensure_running_starts_a_daemon_when_the_published_endpoint_owner_is_dead() {
    let fixture = fixture();
    seed_live_endpoint(&fixture.gwt_home, &fixture.project_root, 424_242);
    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);
    let never_alive = |_pid: u32| false;

    let outcome = supervisor
        .ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &never_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        )
        .expect("ensure running");

    assert!(matches!(outcome, DaemonEnsureOutcome::Spawned { .. }));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

/// A spawn failure must surface the reason instead of being swallowed: a
/// silently missing daemon is exactly the failure mode this Issue is about.
#[test]
fn ensure_running_reports_the_reason_when_the_daemon_cannot_be_started() {
    let fixture = fixture();
    let supervisor = DaemonSupervisor::with_spawner(|_context: &DaemonSpawnContext<'_>| {
        Err(std::io::Error::other("gwtd binary could not be resolved"))
    });

    let error = supervisor
        .ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        )
        .expect_err("spawn failure must be reported");

    assert!(
        error.contains("gwtd binary could not be resolved"),
        "the failure reason must reach the caller: {error}"
    );
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

#[test]
fn ensure_running_records_a_daemon_fault_in_the_error_ledger() {
    let fixture = fixture();
    let _home = gwt_core::test_support::ScopedGwtHome::set(&fixture.gwt_home);
    let supervisor = DaemonSupervisor::with_spawner(|_context: &DaemonSpawnContext<'_>| {
        Err(std::io::Error::other("gwtd binary could not be resolved"))
    });

    let error = supervisor
        .ensure_running(&fixture.project_root)
        .expect_err("spawn failure must be reported");
    assert!(
        error.contains("gwtd binary could not be resolved"),
        "{error}"
    );

    let listed = gwt_core::error_ledger::list_since(None).expect("list");
    assert!(
        listed.iter().any(|row| {
            row.kind == gwt_core::error_ledger::ErrorKind::DaemonFault
                && row.message.contains("gwtd binary could not be resolved")
        }),
        "daemon fault must land in the error ledger: {listed:?}"
    );
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

/// The child must ask for the daemon through gwtd's only sanctioned transport
/// (a stdin JSON envelope — legacy argv is refused with exit 2), and it must
/// run inside the project it serves because the daemon derives its
/// `RuntimeScope` from its own cwd.
#[test]
fn daemon_spawn_request_asks_gwtd_for_daemon_start_inside_the_project() {
    let gwtd = PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwtd");
    let project_root = PathBuf::from("/Users/example/Workbench/project");

    let request = daemon_spawn_request(
        &gwtd,
        &project_root,
        gwt_core::daemon::DaemonStartIntent::GuiManaged,
    );

    assert_eq!(request.program, gwtd);
    assert_eq!(request.current_dir, project_root);
    let envelope: serde_json::Value =
        serde_json::from_str(request.stdin_envelope.trim()).expect("stdin envelope is JSON");
    assert_eq!(envelope["schema_version"], 1);
    assert_eq!(envelope["operation"], "daemon.start");
    assert!(
        envelope["params"].is_object(),
        "gwtd rejects an envelope whose params is not an object: {envelope}"
    );
    assert!(
        request.stdin_envelope.ends_with('\n'),
        "gwtd reads one newline-delimited envelope line"
    );
}

/// The endpoint protocol version the supervisor resolves against must be the
/// one the daemon publishes, or every ensure would spawn a duplicate.
#[test]
fn supervisor_resolves_against_the_current_daemon_protocol_version() {
    let fixture = fixture();
    let scope = seed_live_endpoint(&fixture.gwt_home, &fixture.project_root, std::process::id());
    let endpoint_path = scope.endpoint_path(&fixture.gwt_home);
    let mut endpoint: DaemonEndpoint =
        serde_json::from_slice(&std::fs::read(&endpoint_path).expect("read endpoint"))
            .expect("parse endpoint");
    assert_eq!(endpoint.protocol_version, DAEMON_PROTOCOL_VERSION);

    endpoint.protocol_version = DAEMON_PROTOCOL_VERSION + 1;
    persist_endpoint(&endpoint_path, &endpoint).expect("persist mismatched endpoint");

    let calls = Arc::new(AtomicUsize::new(0));
    let supervisor = counting_supervisor(Arc::clone(&calls), spawn_long_lived_child);

    let outcome = supervisor
        .ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        )
        .expect("ensure running");

    assert!(
        matches!(outcome, DaemonEnsureOutcome::Spawned { .. }),
        "an endpoint from another protocol version cannot be reused: {outcome:?}"
    );
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}

/// The child's diagnostics have to land somewhere. The first isolated
/// end-to-end run of this supervisor produced a daemon that exited instantly
/// with its real reason (`path must be shorter than SUN_LEN`, Issue #3476)
/// discarded to `/dev/null` — a silent daemon failure, which is the same class
/// of bug Issue #3633 exists to remove.
#[test]
fn the_spawn_context_anchors_the_daemon_diagnostic_log_next_to_its_endpoint() {
    let fixture = fixture();
    let seen: Arc<std::sync::Mutex<Option<PathBuf>>> = Arc::new(std::sync::Mutex::new(None));
    let recorder = Arc::clone(&seen);
    let supervisor = DaemonSupervisor::with_spawner(move |context: &DaemonSpawnContext<'_>| {
        *recorder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(context.endpoint_path.to_path_buf());
        spawn_stand_in("sleep", &["30"])
    });

    supervisor
        .ensure_running_with(
            &fixture.project_root,
            DaemonEnsureInputs {
                gwt_home: fixture.gwt_home.clone(),
                is_process_alive: &always_alive,
                expected_daemon_version: env!("CARGO_PKG_VERSION"),
                retire_stale_daemon: &|_, _| {},
            },
        )
        .expect("ensure running");

    let endpoint_path = seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("the spawner receives the endpoint it is expected to publish");
    let scope =
        RuntimeScope::from_project_root(&fixture.project_root, RuntimeTarget::Host).expect("scope");
    assert_eq!(endpoint_path, scope.endpoint_path(&fixture.gwt_home));

    let stderr_log = daemon_stderr_log_path(&endpoint_path);
    assert_eq!(
        stderr_log.parent(),
        endpoint_path.parent(),
        "the diagnostic log belongs beside the endpoint slot an operator inspects"
    );
    assert_ne!(stderr_log, endpoint_path, "it must not shadow the endpoint");
    assert!(stderr_log.to_string_lossy().ends_with(".daemon-stderr.log"));
    supervisor.shutdown();
    supervisor.cleanup_test_children();
}
