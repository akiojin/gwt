//! Cross-process contract tests for the host-wide index coordinator
//! (SPEC #1939 Phase 70 T-IDX-382 / T-IDX-383, Issue #3264).
//!
//! Real OS processes are spawned by re-executing this test binary with
//! `GWT_COORD_ROLE` set; the `coordinator_helper_entry` test doubles as the
//! helper main. Kernel locks are the exclusion truth, so every assertion
//! observes cross-process behavior (ledger files, markers, kill recovery)
//! instead of in-process state.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs2::FileExt;
use gwt_core::index::broker::{
    RefreshBroker, RefreshBrokerClock, RefreshIntent, RefreshReason, RefreshResourceClass,
    RefreshScope, RefreshTarget, RefreshTargetState, REFRESH_INTENT_PROTOCOL_VERSION,
};
use gwt_core::index_coordinator::{
    HeavyYieldReason, IndexCoordinator, JobAdmission, JobOutcome, JobPriority, JobStatus,
    LeaseEventKind, OwnerIdentity, TargetKey, Ticket, COORDINATOR_SCHEMA_VERSION,
    INTERACTIVE_SEARCH_ADMISSION_DEADLINE, MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS,
};

// test-hygiene: allow-short-duration Polling interval inside deadline loops; the observed condition decides.
const POLL: Duration = Duration::from_millis(25);

// ---------------------------------------------------------------------------
// Helper-process entry point
// ---------------------------------------------------------------------------

/// Not a real test: when `GWT_COORD_ROLE` is set this executes one helper
/// role inside a spawned copy of this binary and exits. Without the env var
/// it is a no-op so normal test runs pass through.
#[test]
fn coordinator_helper_entry() {
    let Ok(role) = std::env::var("GWT_COORD_ROLE") else {
        return;
    };
    run_helper_role(&role);
}

fn run_helper_role(role: &str) {
    let root = required_env("GWT_COORD_ROOT");
    if role == "claim-refresh-broker" {
        let ready = PathBuf::from(required_env("GWT_COORD_MARKER"));
        let start_signal = PathBuf::from(required_env("GWT_COORD_SIGNAL"));
        let attempted = PathBuf::from(required_env("GWT_COORD_MARKER2"));
        let complete_signal = PathBuf::from(required_env("GWT_COORD_SIGNAL2"));
        let broker =
            RefreshBroker::open(&root, Duration::ZERO).expect("helper: open refresh broker");
        publish_marker(&ready, b"ready").expect("helper: write refresh broker ready marker");
        poll_until(Duration::from_secs(20), || start_signal.exists());
        let claim = broker.claim_next().expect("helper: claim refresh target");
        write_result(if claim.is_some() { "claimed" } else { "idle" });
        publish_marker(&attempted, b"attempted").expect("helper: write claim attempted marker");
        poll_until(Duration::from_secs(20), || complete_signal.exists());
        if let Some(claim) = claim {
            claim.complete().expect("helper: complete refresh target");
        }
        return;
    }

    let coordinator = match std::env::var("GWT_COORD_CAPACITY") {
        Ok(capacity) => IndexCoordinator::open_verification(
            &root,
            capacity.parse().expect("helper: numeric capacity"),
        ),
        Err(_) => IndexCoordinator::open(&root),
    }
    .expect("helper: open coordinator");
    match role {
        "exit-now" => {}
        "pool-verification-until-signal" => {
            let key = verification_target_from_env();
            let ready = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let release = PathBuf::from(required_env("GWT_COORD_SIGNAL"));
            let ledger = PathBuf::from(required_env("GWT_COORD_LEDGER"));
            let guard = expect_owner(
                coordinator
                    .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(20))
                    .expect("helper: request pooled verification"),
            );
            let lease = guard
                .acquire_heavy_with_ttl(Duration::from_secs(20), Duration::from_secs(300))
                .expect("helper: acquire pooled verification");
            lease
                .publish_progress(1, 3, 400)
                .expect("publish slot progress");
            locked_counter_add(&ledger, 1);
            publish_marker(&ready, b"ready").expect("helper: publish pool admission");
            poll_until(Duration::from_secs(20), || release.exists());
            locked_counter_add(&ledger, -1);
            lease
                .release()
                .expect("helper: release pooled verification");
            guard
                .complete(JobOutcome::Completed)
                .expect("helper: complete pool job");
        }
        "heavy-job" => {
            let key = target_from_env();
            let hold = Duration::from_millis(required_env_u64("GWT_COORD_HOLD_MS"));
            let ledger = PathBuf::from(required_env("GWT_COORD_LEDGER"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                .expect("helper: request job");
            let guard = expect_owner(admission);
            let heavy = guard
                .acquire_heavy(Duration::from_secs(20))
                .expect("helper: acquire heavy");
            locked_counter_add(&ledger, 1);
            std::thread::sleep(hold);
            locked_counter_add(&ledger, -1);
            drop(heavy);
            guard
                .complete(JobOutcome::Completed)
                .expect("helper: complete");
            write_result("done");
        }
        "verification-job" => {
            // SPEC #3576 T-001: a heavy verification run is an ordinary
            // claimant of the same host-wide heavy lease, so it must
            // serialize against index jobs on the shared ledger.
            let key = verification_target_from_env();
            let hold = Duration::from_millis(required_env_u64("GWT_COORD_HOLD_MS"));
            let ttl = Duration::from_millis(required_env_u64("GWT_COORD_TTL_MS"));
            let ledger = PathBuf::from(required_env("GWT_COORD_LEDGER"));
            let admission = coordinator
                .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(20))
                .expect("helper: request verification job");
            let guard = expect_owner(admission);
            let lease = guard
                .acquire_heavy_with_ttl(Duration::from_secs(20), ttl)
                .expect("helper: acquire verification lease");
            locked_counter_add(&ledger, 1);
            std::thread::sleep(hold);
            locked_counter_add(&ledger, -1);
            lease.release().expect("helper: release verification lease");
            guard
                .complete(JobOutcome::Completed)
                .expect("helper: complete");
            write_result("done");
        }
        "hold-verification-and-park" => {
            // SPEC #3576 T-006: the owner parks while holding the lease so
            // the parent can kill it and prove kernel auto-release still
            // wins over a not-yet-expired TTL.
            let key = verification_target_from_env();
            let ttl = Duration::from_millis(required_env_u64("GWT_COORD_TTL_MS"));
            let ready = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let admission = coordinator
                .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(20))
                .expect("helper: request verification job");
            let guard = expect_owner(admission);
            let _lease = guard
                .acquire_heavy_with_ttl(Duration::from_secs(20), ttl)
                .expect("helper: acquire verification lease");
            publish_marker(&ready, b"ready").expect("helper: write ready marker");
            std::thread::sleep(Duration::from_secs(60));
        }
        "own-until-waiters" => {
            let key = target_from_env();
            let waiters = required_env_u64("GWT_COORD_WAITERS") as usize;
            let build_count = PathBuf::from(required_env("GWT_COORD_BUILD_COUNT"));
            let started = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                .expect("helper: request job");
            let guard = expect_owner(admission);
            publish_marker(&started, b"started").expect("helper: write started marker");
            poll_until(Duration::from_secs(20), || {
                guard.waiter_count().expect("helper: waiter count") >= waiters
            });
            locked_counter_add(&build_count, 1);
            guard
                .complete(JobOutcome::Completed)
                .expect("helper: complete");
            write_result("owner-done");
        }
        "own-until-departure" => {
            let key = target_from_env();
            let build_count = PathBuf::from(required_env("GWT_COORD_BUILD_COUNT"));
            let started = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let saw_two = PathBuf::from(required_env("GWT_COORD_MARKER2"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                .expect("helper: request job");
            let guard = expect_owner(admission);
            publish_marker(&started, b"started").expect("helper: write started marker");
            poll_until(Duration::from_secs(20), || {
                guard.waiter_count().expect("helper: waiter count") >= 2
            });
            publish_marker(&saw_two, b"two-waiters").expect("helper: write waiters marker");
            poll_until(Duration::from_secs(20), || {
                guard.waiter_count().expect("helper: waiter count") <= 1
            });
            locked_counter_add(&build_count, 1);
            guard
                .complete(JobOutcome::Completed)
                .expect("helper: complete");
            write_result("owner-done");
        }
        "join-target" => {
            let key = target_from_env();
            let build_count = PathBuf::from(required_env("GWT_COORD_BUILD_COUNT"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                .expect("helper: request job");
            match admission {
                JobAdmission::Owner(guard) => {
                    locked_counter_add(&build_count, 1);
                    guard
                        .complete(JobOutcome::Completed)
                        .expect("helper: complete");
                    write_result("owner-done");
                }
                JobAdmission::Joined(waiter) => {
                    let outcome = waiter
                        .wait(Duration::from_secs(20))
                        .expect("helper: wait for shared outcome");
                    write_result(&format!("waiter:{outcome:?}"));
                }
            }
        }
        "join-then-depart-on-signal" => {
            let key = target_from_env();
            let joined = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let signal = PathBuf::from(required_env("GWT_COORD_SIGNAL"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                .expect("helper: request job");
            let waiter = match admission {
                JobAdmission::Joined(waiter) => waiter,
                JobAdmission::Owner(_) => panic!("helper: expected to join, became owner"),
            };
            publish_marker(&joined, b"joined").expect("helper: write joined marker");
            poll_until(Duration::from_secs(20), || signal.exists());
            drop(waiter);
            write_result("departed");
        }
        "issues-index-hold-heavy" => {
            // Issue #4140: the issues index job holds the host-wide heavy
            // lease for the whole runner child. It must hand the lease back
            // as soon as a verification claimant queues behind it, or once
            // its hold cap lapses — whichever comes first — while its own
            // job keeps running.
            let key = target_from_env();
            let ttl = Duration::from_millis(required_env_u64("GWT_COORD_TTL_MS"));
            let ready = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let stop = PathBuf::from(required_env("GWT_COORD_SIGNAL"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                .expect("helper: request issues index job");
            let guard = expect_owner(admission);
            let heavy = guard
                .acquire_heavy_with_ttl(Duration::from_secs(20), ttl)
                .expect("helper: acquire issues index heavy lease");
            publish_marker(&ready, b"ready").expect("helper: write ready marker");
            let yielded = heavy.hold_while(POLL, || !stop.exists());
            // Best-effort: a parent that already failed takes its arena with
            // it, and a helper that panics on the missing file would bury the
            // parent's diagnosis under its own.
            let _ = publish_marker(
                &PathBuf::from(required_env("GWT_COORD_RESULT")),
                match yielded {
                    Some(reason) => reason.as_str(),
                    None => "job-finished",
                }
                .as_bytes(),
            );
            let deadline = Instant::now() + Duration::from_secs(20);
            while !stop.exists() && Instant::now() < deadline {
                std::thread::sleep(POLL);
            }
            let _ = guard.complete(JobOutcome::Completed);
        }
        "queue-for-heavy" => {
            // Issue #4169: one worktree queueing for the host-wide lease. It
            // records the moment it is granted and then parks, so the parent
            // decides when the lease moves on and can observe who is next.
            let key = verification_target_from_env();
            let label = required_env("GWT_COORD_LABEL");
            let order = PathBuf::from(required_env("GWT_COORD_ORDER"));
            let release = PathBuf::from(required_env("GWT_COORD_SIGNAL"));
            let admission = coordinator
                .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(20))
                .expect("helper: request verification job");
            let guard = expect_owner(admission);
            if label != "first" {
                // Retry while the earlier reservations have no live process.
                let probe = guard
                    .acquire_heavy_with_ttl(Duration::from_millis(100), Duration::from_secs(300));
                let deferred = matches!(
                    probe,
                    Err(gwt_core::index_coordinator::CoordinatorError::Timeout { .. })
                );
                publish_marker(
                    &PathBuf::from(required_env("GWT_COORD_MARKER")),
                    if deferred { "deferred" } else { "overtook" }.as_bytes(),
                )
                .expect("helper: report retry outcome");
                if !deferred {
                    return;
                }
            }
            let lease = guard
                .acquire_heavy_with_ttl(Duration::from_secs(120), Duration::from_secs(300))
                .expect("helper: acquire queued heavy lease");
            locked_append_line(&order, &label);
            poll_until(Duration::from_secs(120), || release.exists());
            lease.release().expect("helper: release queued heavy lease");
            guard
                .complete(JobOutcome::Completed)
                .expect("helper: complete");
            write_result("done");
        }
        "hold-heavy-and-park" => {
            let key = target_from_env();
            let ready = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                .expect("helper: request job");
            let guard = expect_owner(admission);
            let _heavy = guard
                .acquire_heavy(Duration::from_secs(20))
                .expect("helper: acquire heavy");
            publish_marker(&ready, b"ready").expect("helper: write ready marker");
            // Park until the parent kills this process (T-IDX-383 lock owner
            // kill: the kernel must auto-release both locks).
            std::thread::sleep(Duration::from_secs(60));
        }
        "search-heavy" => {
            // SPEC #1939 Phase 71 T-IDX-437 / FR-417: `search-multi` encodes a
            // query with the same model, so it claims the same host-wide heavy
            // lease as a build. Search owns no build target, so it takes the
            // heavy lease directly rather than through a target job.
            let key = search_target_from_env();
            let hold = Duration::from_millis(required_env_u64("GWT_COORD_HOLD_MS"));
            let ledger = PathBuf::from(required_env("GWT_COORD_LEDGER"));
            let lease = coordinator
                .acquire_interactive_search_heavy(&key, Duration::from_secs(20))
                .expect("helper: acquire interactive search heavy lease");
            locked_counter_add(&ledger, 1);
            std::thread::sleep(hold);
            locked_counter_add(&ledger, -1);
            lease.release().expect("helper: release search heavy lease");
            write_result("done");
        }
        "background-heavy-claim" => {
            // A background continuation queued behind the heavy lease. It
            // marks the instant it is granted so the parent can prove the
            // interactive burst cap actually let it through (FR-418).
            let key = target_from_env();
            let hold = Duration::from_millis(required_env_u64("GWT_COORD_HOLD_MS"));
            let granted = PathBuf::from(required_env("GWT_COORD_MARKER"));
            let admission = coordinator
                .request_job(&key, JobPriority::Background, Duration::from_secs(30))
                .expect("helper: request background job");
            let guard = expect_owner(admission);
            let lease = guard
                .acquire_heavy(Duration::from_secs(30))
                .expect("helper: acquire background heavy lease");
            publish_marker(&granted, b"granted").expect("helper: write granted marker");
            std::thread::sleep(hold);
            lease.release().expect("helper: release background lease");
            guard
                .complete(JobOutcome::Completed)
                .expect("helper: complete background job");
            write_result("done");
        }
        "background-heavy-loop" => {
            // A background index worker that keeps asking for the lease for as
            // long as the parent drives interactive traffic, tallying every
            // turn it is granted. The tally is what shows the interactive
            // burst cap leaves room for background work (FR-418).
            let key = target_from_env();
            let ledger = PathBuf::from(required_env("GWT_COORD_LEDGER"));
            let stop = PathBuf::from(required_env("GWT_COORD_SIGNAL"));
            let ready = PathBuf::from(required_env("GWT_COORD_MARKER"));
            publish_marker(&ready, b"ready").expect("helper: write ready marker");
            while !stop.exists() {
                let admission = coordinator
                    .request_job(&key, JobPriority::Background, Duration::from_secs(20))
                    .expect("helper: request background job");
                let guard = expect_owner(admission);
                if let Ok(lease) = guard.acquire_heavy(Duration::from_millis(500)) {
                    locked_counter_add(&ledger, 1);
                    // test-hygiene: allow-short-duration Simulated lease hold of the background worker; only the tally is asserted.
                    std::thread::sleep(Duration::from_millis(20));
                    lease.release().expect("helper: release background lease");
                }
                guard
                    .complete(JobOutcome::Completed)
                    .expect("helper: complete background job");
                // test-hygiene: allow-short-duration Pause between background requests; only the tally is asserted.
                std::thread::sleep(Duration::from_millis(5));
            }
            write_result("done");
        }
        other => panic!("unknown helper role: {other}"),
    }
}

fn expect_owner(admission: JobAdmission) -> gwt_core::index_coordinator::TargetJobGuard {
    match admission {
        JobAdmission::Owner(guard) => guard,
        JobAdmission::Joined(_) => panic!("helper: expected job ownership, joined instead"),
    }
}

fn target_from_env() -> TargetKey {
    let raw = required_env("GWT_COORD_TARGET");
    let mut parts = raw.split('|');
    let repo = parts.next().expect("target repo");
    let scope = parts.next().expect("target scope");
    let worktree = parts.next().unwrap_or("");
    if worktree.is_empty() {
        TargetKey::repo_shared(repo, scope)
    } else {
        TargetKey::worktree(repo, scope, worktree)
    }
}

/// `GWT_COORD_SEARCH_TARGET` is `repo_hash|worktree_hash`; the scope is fixed
/// by [`TargetKey::search`]. An empty worktree means a repo-shared search.
fn search_target_from_env() -> TargetKey {
    let raw = required_env("GWT_COORD_SEARCH_TARGET");
    let mut parts = raw.split('|');
    let repo = parts.next().expect("search repo");
    let worktree = parts.next().unwrap_or("");
    TargetKey::search(repo, (!worktree.is_empty()).then_some(worktree))
}

/// `GWT_COORD_VERIFY_TARGET` is `repo_hash|worktree_hash`; the scope is fixed
/// by [`TargetKey::verification`].
fn verification_target_from_env() -> TargetKey {
    let raw = required_env("GWT_COORD_VERIFY_TARGET");
    let mut parts = raw.split('|');
    let repo = parts.next().expect("verification repo");
    let worktree = parts.next().expect("verification worktree");
    TargetKey::verification(repo, worktree)
}

fn required_env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("helper env {name} missing"))
}

fn required_env_u64(name: &str) -> u64 {
    required_env(name)
        .parse()
        .unwrap_or_else(|_| panic!("helper env {name} must be u64"))
}

fn write_result(content: &str) {
    let path = PathBuf::from(required_env("GWT_COORD_RESULT"));
    publish_marker(&path, content.as_bytes()).expect("helper: write result");
}

// ---------------------------------------------------------------------------
// Shared cross-process primitives (ledger / polling / spawn)
// ---------------------------------------------------------------------------

/// fs2-locked JSON counter: `{"current": i64, "max": i64}`. Used to observe
/// how many heavy leases are live at once across processes.
fn locked_counter_add(path: &Path, delta: i64) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .expect("open counter");
    file.lock_exclusive().expect("lock counter");
    let mut raw = String::new();
    file.read_to_string(&mut raw).expect("read counter");
    let (mut current, mut max) = parse_counter(&raw);
    current += delta;
    if current > max {
        max = current;
    }
    file.seek(SeekFrom::Start(0)).expect("seek counter");
    file.set_len(0).expect("truncate counter");
    file.write_all(format!("{{\"current\":{current},\"max\":{max}}}").as_bytes())
        .expect("write counter");
    fs2::FileExt::unlock(&file).expect("unlock counter");
}

/// fs2-locked append-only log of grant order (Issue #4169), so several
/// processes can record who was served without interleaving a line.
fn locked_append_line(path: &Path, line: &str) {
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .expect("open order log");
    file.lock_exclusive().expect("lock order log");
    let mut handle = &file;
    handle
        .write_all(format!("{line}\n").as_bytes())
        .expect("write order log");
    handle.flush().expect("flush order log");
    fs2::FileExt::unlock(&file).expect("unlock order log");
}

/// Reads a file its writer maintains under an fs2 lock, taking the same lock.
///
/// Issue #4360: the ledgers above are rewritten (truncate then refill) or
/// appended to while the writer holds the exclusive lock, so an unlocked
/// reader can catch the file empty or half-written. `None` means the writer
/// has not created it yet, which is a real "nothing recorded" answer — unlike
/// a torn read, which the shared lock now makes unobservable.
fn read_locked(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    fs2::FileExt::lock_shared(&file).expect("lock ledger for reading");
    let mut raw = String::new();
    let mut handle = &file;
    handle.read_to_string(&mut raw).expect("read ledger");
    fs2::FileExt::unlock(&file).expect("unlock ledger");
    Some(raw)
}

fn read_lines(path: &Path) -> Vec<String> {
    read_locked(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn read_counter(path: &Path) -> (i64, i64) {
    parse_counter(&read_locked(path).unwrap_or_default())
}

fn parse_counter(raw: &str) -> (i64, i64) {
    if raw.trim().is_empty() {
        return (0, 0);
    }
    let value: serde_json::Value = serde_json::from_str(raw).expect("counter json");
    (
        value["current"].as_i64().unwrap_or(0),
        value["max"].as_i64().unwrap_or(0),
    )
}

fn poll_until(deadline: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if done() {
            return;
        }
        std::thread::sleep(POLL);
    }
    panic!("poll_until timed out after {deadline:?}");
}

/// Publishes a cross-process marker or result so that its appearance and its
/// content become the same instant (Issue #4360).
///
/// This is the shared [`gwt_core::atomic_file::write_atomic`] primitive under
/// a name that says what a marker is for; the daemon endpoint descriptor and
/// the verification lease release channel publish through the same function.
fn publish_marker(path: &Path, content: &[u8]) -> std::io::Result<()> {
    gwt_core::atomic_file::write_atomic(path, content)
}

/// Waits until `path` holds readable, complete content and returns it.
///
/// Every marker and result this suite publishes is non-empty, so an empty read
/// is an unfinished write rather than a value (Issue #4360). Returning it as
/// `""` is what turned the race into `left: "" / right: "cap-reached"`, so the
/// reader keeps waiting instead and fails loudly when the content never lands.
fn read_when_published(path: &Path, deadline: Duration) -> String {
    let start = Instant::now();
    loop {
        if let Ok(content) = fs::read_to_string(path) {
            if !content.is_empty() {
                return content;
            }
        }
        assert!(
            start.elapsed() < deadline,
            "file {} was not published within {deadline:?}",
            path.display()
        );
        std::thread::sleep(POLL);
    }
}

/// Waits for a marker whose content carries no information beyond "it
/// happened". It still waits for the published content rather than for mere
/// existence, so callers cannot observe a half-written marker.
fn wait_for_file(path: &Path, deadline: Duration) {
    read_when_published(path, deadline);
}

// ---------------------------------------------------------------------------
// Issue #4360: cross-process marker publication must be all-or-nothing
// ---------------------------------------------------------------------------

/// AC-1 (writer side): publication replaces the file instead of truncating it.
#[test]
fn publish_marker_preserves_the_previous_file_contents() {
    let arena = TestArena::new();
    let path = arena.path("published-marker");
    let previous = arena.path("previous-marker");
    publish_marker(&path, b"queued").expect("publish initial marker");

    // A hard link observes the old file without an open reader competing with
    // Windows rename. Direct writes mutate both paths and fail deterministically.
    fs::hard_link(&path, &previous).expect("retain the previous marker");
    publish_marker(&path, b"completed-with-result").expect("publish replacement marker");

    assert_eq!(
        fs::read(&previous).expect("read previous marker"),
        b"queued"
    );
    assert_eq!(
        fs::read(&path).expect("read published marker"),
        b"completed-with-result"
    );
}

/// AC-2 (reader side): an existing-but-empty file is an unfinished write, not
/// a value. The reader keeps waiting for the content instead of handing an
/// empty string to the assertion.
#[test]
fn read_when_published_waits_out_an_existing_but_empty_file() {
    let arena = TestArena::new();
    let path = arena.path("late-content");
    fs::write(&path, b"").expect("create the half-written destination");

    let writer = {
        let path = path.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            publish_marker(&path, b"cap-reached").expect("publish late content");
        })
    };

    assert_eq!(
        read_when_published(&path, Duration::from_secs(10)),
        "cap-reached",
        "an existing but empty file must not be read as a finished value"
    );
    writer.join().expect("writer thread");
}

struct HelperSpawn {
    child: Child,
    label: String,
}

fn spawn_helper(label: &str, envs: &[(&str, String)]) -> HelperSpawn {
    let exe = std::env::current_exe().expect("current test binary");
    let mut command = gwt_core::process::hidden_command(exe);
    command
        .arg("coordinator_helper_entry")
        .arg("--exact")
        .arg("--nocapture")
        .arg("--test-threads=1");
    for (key, value) in envs {
        command.env(key, value);
    }
    let child = command.spawn().expect("spawn helper process");
    HelperSpawn {
        child,
        label: label.to_string(),
    }
}

fn wait_success(mut spawn: HelperSpawn, deadline: Duration) {
    let start = Instant::now();
    loop {
        match spawn.child.try_wait().expect("try_wait helper") {
            Some(status) => {
                assert!(
                    status.success(),
                    "helper {} exited with {status}",
                    spawn.label
                );
                return;
            }
            None if start.elapsed() >= deadline => {
                let _ = spawn.child.kill();
                panic!("helper {} did not exit within {deadline:?}", spawn.label);
            }
            None => std::thread::sleep(POLL),
        }
    }
}

struct TestArena {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    coord_root: PathBuf,
}

impl TestArena {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();
        let coord_root = root.join("coordinator");
        Self {
            _tmp: tmp,
            root,
            coord_root,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn coord_env(&self) -> (&str, String) {
        (
            "GWT_COORD_ROOT",
            self.coord_root.to_string_lossy().into_owned(),
        )
    }
}

fn write_stale_ticket(path: &Path, target: &TargetKey, pid: u32, start_id: &str) {
    let ticket = Ticket {
        schema_version: COORDINATOR_SCHEMA_VERSION,
        target: target.file_stem(),
        priority: JobPriority::Background,
        owner: OwnerIdentity {
            pid,
            start_id: start_id.to_string(),
        },
        acquired_at_ms: 0,
        lease_id: None,
        expires_at_ms: None,
        ttl_renewed: None,
        holder_nice: None,
        holder_spawn_host: None,
        holder_context: None,
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create ticket dir");
    }
    fs::write(path, serde_json::to_vec(&ticket).expect("ticket json")).expect("write ticket");
}

/// Issue #5082 T-2: measure admission independently of workload CPU demand.
/// Twelve real processes use the same one-second workload and distinct targets.
/// This is a benchmark, not a timing assertion in the regular regression suite.
#[test]
#[ignore = "explicit twelve-claimant admission baseline"]
fn verification_twelve_claimant_serial_baseline() {
    let arena = TestArena::new();
    let ledger = arena.path("throughput-ledger.json");
    let started = Instant::now();
    let mut children = Vec::new();
    for index in 0..12 {
        let label = format!("verification-{index}");
        let result = arena.path(&format!("result-{index}"));
        children.push(spawn_helper(
            &label,
            &[
                ("GWT_COORD_ROLE", "verification-job".to_string()),
                arena.coord_env(),
                ("GWT_COORD_VERIFY_TARGET", format!("repo|worktree-{index}")),
                ("GWT_COORD_HOLD_MS", "1000".to_string()),
                ("GWT_COORD_TTL_MS", "60000".to_string()),
                ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
                ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
            ],
        ));
    }
    for child in children {
        wait_success(child, Duration::from_secs(60));
    }
    for index in 0..12 {
        assert_eq!(
            fs::read_to_string(arena.path(&format!("result-{index}"))).unwrap(),
            "done"
        );
    }
    let (current, maximum) = read_counter(&ledger);
    assert_eq!((current, maximum), (0, 1));
    println!(
        "Issue #5082 serial admission: claimants=12 completed=12 maximum={maximum} elapsed_ms={}",
        started.elapsed().as_millis()
    );
}

fn verification_owner(
    coordinator: &IndexCoordinator,
    worktree: &str,
) -> gwt_core::index_coordinator::TargetJobGuard {
    expect_owner(
        coordinator
            .request_job(
                &TargetKey::verification("pool-repo", worktree),
                JobPriority::ManualRebuild,
                Duration::ZERO,
            )
            .expect("own verification target"),
    )
}

#[test]
fn verification_pool_admits_three_cross_project_processes_and_bounds_later_claimants() {
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open_verification(&arena.coord_root, 3).unwrap();
    let ledger = arena.path("pool-ledger");
    let release = arena.path("release-pool");
    let mut helpers = Vec::new();
    for index in 0..6 {
        let project = if index == 0 {
            "foreign-repo"
        } else {
            "pool-repo"
        };
        let ready = arena.path(&format!("pool-ready-{index}"));
        helpers.push(spawn_helper(
            &format!("pool-{index}"),
            &[
                (
                    "GWT_COORD_ROLE",
                    "pool-verification-until-signal".to_string(),
                ),
                arena.coord_env(),
                ("GWT_COORD_CAPACITY", "3".to_string()),
                ("GWT_COORD_VERIFY_TARGET", format!("{project}|wt-{index}")),
                ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
                ("GWT_COORD_SIGNAL", release.to_string_lossy().into_owned()),
                ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
            ],
        ));
        if index < 3 {
            wait_for_file(&ready, Duration::from_secs(20));
        }
    }
    poll_until(Duration::from_secs(20), || {
        coordinator.heavy_pool_status().unwrap().queue.len() == 3
    });
    let status = coordinator.heavy_pool_status().unwrap();
    assert_eq!((status.capacity, status.used, status.available), (3, 3, 0));
    assert_eq!(
        status.slots.iter().filter(|slot| slot.status.held).count(),
        3
    );
    let holders: Vec<_> = status
        .slots
        .iter()
        .filter(|slot| slot.status.held)
        .collect();
    let mut targets: Vec<_> = holders
        .iter()
        .map(|slot| slot.status.target.as_deref().unwrap())
        .collect();
    targets.sort();
    assert_eq!(
        targets,
        [
            "foreign-repo--verification--wt-0",
            "pool-repo--verification--wt-1",
            "pool-repo--verification--wt-2"
        ]
    );
    let pids: std::collections::HashSet<_> = holders
        .iter()
        .map(|slot| slot.status.owner.as_ref().unwrap().pid)
        .collect();
    assert_eq!(
        pids.len(),
        3,
        "all three OS processes must be admitted before any is released"
    );
    println!("Issue #5662 AC-2: capacity=3 running=3 available=0; foreign-project=1 same-project=2; holder_pids={pids:?}");
    assert_eq!(read_counter(&ledger), (3, 3));
    publish_marker(&release, b"release").unwrap();
    for helper in helpers {
        wait_success(helper, Duration::from_secs(20));
    }
    assert_eq!(read_counter(&ledger), (0, 3));
}

#[test]
fn verification_pool_keeps_fifo_reservations_and_counts_holders_after_capacity_decreases() {
    use gwt_core::index_coordinator::CoordinatorError;
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let first = verification_owner(&coordinator, "first");
    let second = verification_owner(&coordinator, "second");
    let early = verification_owner(&coordinator, "early");
    let later = verification_owner(&coordinator, "later");
    let first_lease = first.acquire_heavy(Duration::ZERO).unwrap();
    let second_lease = second.acquire_heavy(Duration::ZERO).unwrap();
    assert!(matches!(
        early.acquire_heavy(Duration::ZERO),
        Err(CoordinatorError::Timeout { .. })
    ));
    let arrival = coordinator.heavy_pool_status().unwrap().queue[0].queued_at_ms;
    assert!(matches!(
        later.acquire_heavy(Duration::ZERO),
        Err(CoordinatorError::Timeout { .. })
    ));
    drop(first_lease);
    let reduced = IndexCoordinator::open_verification(&arena.coord_root, 1).unwrap();
    assert_eq!(
        (
            reduced.heavy_pool_status().unwrap().used,
            reduced.heavy_pool_status().unwrap().available
        ),
        (1, 0)
    );
    let reduced_later = verification_owner(&reduced, "reduced-later");
    assert!(matches!(
        reduced_later.acquire_heavy(Duration::ZERO),
        Err(CoordinatorError::Timeout { .. })
    ));
    assert!(matches!(
        later.acquire_heavy(Duration::ZERO),
        Err(CoordinatorError::Timeout { .. })
    ));
    assert!(
        matches!(
            early.acquire_heavy(Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ),
        "an old handle must obey the lowered capacity"
    );
    assert_eq!(coordinator.heavy_pool_status().unwrap().capacity, 1);
    assert_eq!(
        coordinator.heavy_pool_status().unwrap().queue[0].queued_at_ms,
        arrival
    );
    drop(second_lease);
    let early_lease = early
        .acquire_heavy(Duration::ZERO)
        .expect("earlier deferred reservation gets free slot");
    drop(early_lease);
    let later_lease = later
        .acquire_heavy(Duration::ZERO)
        .expect("later follows early");
    drop(later_lease);
}

#[test]
fn verification_pool_reserves_disk_before_grant_and_restores_it_on_release() {
    use gwt_core::index_coordinator::{CoordinatorError, VerificationDiskBudget};
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let available = fs2::available_space(&arena.root).unwrap();
    let budget = VerificationDiskBudget {
        volume: "arena-volume".to_string(),
        path: arena.root.clone(),
        bytes: available / 4 * 3,
        floor_bytes: 0,
    };
    let first = verification_owner(&coordinator, "disk-first");
    let second = verification_owner(&coordinator, "disk-second");
    let first_lease = first
        .acquire_heavy_with_disk_budget(Duration::ZERO, Duration::from_secs(60), &budget)
        .unwrap();
    assert!(
        matches!(
            second.acquire_heavy_with_disk_budget(Duration::ZERO, Duration::from_secs(60), &budget),
            Err(CoordinatorError::Timeout { .. })
        ),
        "two reservations cannot spend the same free bytes"
    );
    drop(first_lease);
    second
        .acquire_heavy_with_disk_budget(Duration::ZERO, Duration::from_secs(60), &budget)
        .expect("released slot returns its disk reservation");
}

#[test]
fn verification_pool_status_explains_disk_floor_with_all_slots_free() {
    use gwt_core::index_coordinator::VerificationDiskBudget;

    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let total = fs2::total_space(&arena.root).unwrap();
    let budget = VerificationDiskBudget {
        volume: "arena-volume".into(),
        path: arena.root.clone(),
        bytes: 1,
        floor_bytes: total - 1,
    };
    let second = verification_owner(&coordinator, "disk-waiter");
    let waiting_budget = budget.clone();
    let waiter = std::thread::spawn(move || {
        second.acquire_heavy_with_disk_budget(
            Duration::from_secs(10),
            Duration::from_secs(60),
            &waiting_budget,
        )
    });
    // test-hygiene: allow-wall-clock-deadline Bound the wait for a live OS registration.
    let deadline = Instant::now() + Duration::from_secs(5);
    let pool = loop {
        let pool = coordinator.heavy_pool_status().unwrap();
        if pool.queue.iter().any(|entry| entry.resident) {
            break pool;
        }
        // test-hygiene: allow-wall-clock-deadline Report a broken live registration promptly.
        assert!(Instant::now() < deadline, "waiter did not become resident");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(pool.used, 0, "no slot is held");
    assert_eq!(pool.available, 2, "all physical slots remain free");
    let waiting = pool.queue.iter().find(|entry| entry.resident).unwrap();
    let disk = &waiting.disk_admission.as_ref().unwrap()[0];
    assert_eq!(disk.volume, budget.volume);
    assert_eq!(disk.path, budget.path);
    assert_eq!(disk.reserved_bytes, 0);
    assert_eq!(disk.reserve_bytes, budget.bytes);
    assert_eq!(disk.floor_bytes, budget.floor_bytes);
    assert_eq!(disk.required_bytes, u128::from(total));
    assert_eq!(disk.shortfall_bytes, u128::from(total - disk.free_bytes));
    assert!(disk.blocked);
    assert!(disk.shortfall_bytes > 0);
    assert!(matches!(
        waiter.join().unwrap(),
        Err(gwt_core::index_coordinator::CoordinatorError::Timeout { .. })
    ));
}

#[test]
fn verification_pool_refuses_impossible_volume_before_waiting() {
    use gwt_core::index_coordinator::{CoordinatorError, VerificationDiskBudget};
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let guard = verification_owner(&coordinator, "multiple-volumes");
    let total = fs2::total_space(&arena.root).unwrap();
    let mut budgets = [
        VerificationDiskBudget {
            volume: "target-volume".into(),
            path: arena.root.clone(),
            bytes: 0,
            floor_bytes: 0,
        },
        VerificationDiskBudget {
            volume: "temp-volume".into(),
            path: arena.root.clone(),
            bytes: 1,
            floor_bytes: total,
        },
    ];
    let refusal = guard
        .acquire_heavy_with_disk_budgets(Duration::ZERO, Duration::from_secs(60), &budgets)
        .err()
        .expect("the volume can never fit the floor and one reserved byte");
    assert!(
        matches!(refusal, CoordinatorError::Unavailable(_)),
        "{refusal}"
    );
    let diagnostic = refusal.to_string();
    assert!(diagnostic.contains("volume=temp-volume"), "{diagnostic}");
    assert!(
        diagnostic.contains(&format!("path={}", arena.root.display())),
        "{diagnostic}"
    );
    assert!(diagnostic.contains("reserve=1"), "{diagnostic}");
    assert!(
        diagnostic.contains(&format!("floor={total}")),
        "{diagnostic}"
    );
    assert!(diagnostic.contains("free="), "{diagnostic}");
    assert_eq!(
        coordinator.heavy_pool_status().unwrap().used,
        0,
        "a refused volume must publish no partial grant"
    );
    budgets[1].bytes = 0;
    budgets[1].floor_bytes = 0;
    guard
        .acquire_heavy_with_disk_budgets(Duration::ZERO, Duration::from_secs(60), &budgets)
        .expect("retry acquires both valid volume reservations together");
}

#[test]
fn verification_unknown_resource_fallback_excludes_every_pool_slot() {
    use gwt_core::index_coordinator::{CoordinatorError, VerificationDiskBudget};
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let fallback = verification_owner(&coordinator, "unknown-command");
    let known = verification_owner(&coordinator, "known-command");
    let budgets = [VerificationDiskBudget {
        volume: "arena-volume".into(),
        path: arena.root.clone(),
        bytes: 0,
        floor_bytes: 0,
    }];
    let lease = fallback
        .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, Duration::from_secs(60), &budgets)
        .unwrap();
    assert!(
        matches!(
            known.acquire_heavy(Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ),
        "unknown resources require exclusion of the entire pool"
    );
    let status = coordinator.heavy_pool_status().unwrap();
    assert_eq!(status.available, 0);
    assert!(status
        .slots
        .iter()
        .any(|slot| slot.slot.is_none() && slot.status.lease_id.as_deref() == Some(lease.id())));
    drop(lease);
    known
        .acquire_heavy(Duration::ZERO)
        .expect("known command resumes after fallback release");
}

#[test]
fn verification_pool_isolates_tickets_progress_and_renewal_per_slot() {
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let first = verification_owner(&coordinator, "first");
    let second = verification_owner(&coordinator, "second");
    let mut first_lease = first
        .acquire_heavy_with_ttl(Duration::ZERO, Duration::from_secs(60))
        .unwrap();
    let second_lease = second
        .acquire_heavy_with_ttl(Duration::ZERO, Duration::from_secs(60))
        .unwrap();
    first_lease.publish_progress(1, 3, 400).unwrap();
    second_lease.publish_progress(2, 6, 900).unwrap();
    first_lease
        .extend_until(first_lease.expires_at_ms().unwrap() + 60_000)
        .unwrap();
    let status = coordinator.heavy_pool_status().unwrap();
    let first_status = &status
        .slots
        .iter()
        .find(|slot| slot.status.lease_id.as_deref() == Some(first_lease.id()))
        .unwrap()
        .status;
    let second_status = &status
        .slots
        .iter()
        .find(|slot| slot.status.lease_id.as_deref() == Some(second_lease.id()))
        .unwrap()
        .status;
    assert_eq!(
        (
            first_status.remaining_batches,
            first_status.estimated_remaining_ms,
            first_status.ttl_renewed
        ),
        (Some(2), Some(800), Some(true))
    );
    assert_eq!(
        (
            second_status.remaining_batches,
            second_status.estimated_remaining_ms,
            second_status.ttl_renewed
        ),
        (Some(4), Some(3600), Some(false))
    );
    assert!(
        !coordinator.heavy_ticket_path().exists(),
        "pool must not overwrite the legacy ticket"
    );
    drop(first_lease);
    assert!(coordinator
        .heavy_pool_status()
        .unwrap()
        .slots
        .iter()
        .any(|slot| slot.status.lease_id.as_deref() == Some(second_lease.id())));
    assert_eq!(
        coordinator
            .lease_events()
            .unwrap()
            .iter()
            .filter(|event| event.kind == LeaseEventKind::Acquired)
            .count(),
        2
    );
}

#[test]
fn verification_pool_and_legacy_exclusive_holders_cannot_overlap() {
    use gwt_core::index_coordinator::CoordinatorError;
    let arena = TestArena::new();
    let legacy = IndexCoordinator::open(&arena.coord_root).unwrap();
    let pool = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let legacy_owner = verification_owner(&legacy, "legacy");
    let new_owner = verification_owner(&pool, "new");
    let old_lease = legacy_owner.acquire_heavy(Duration::ZERO).unwrap();
    assert!(matches!(
        new_owner.acquire_heavy(Duration::ZERO),
        Err(CoordinatorError::Timeout { .. })
    ));
    assert_eq!(
        pool.heavy_pool_status()
            .unwrap()
            .slots
            .iter()
            .filter(|slot| slot.slot.is_none() && slot.status.held)
            .count(),
        1
    );
    drop(old_lease);
    let new_lease = new_owner.acquire_heavy(Duration::ZERO).unwrap();
    assert!(matches!(
        legacy_owner.acquire_heavy(Duration::ZERO),
        Err(CoordinatorError::Timeout { .. })
    ));
    drop(new_lease);
    legacy_owner
        .acquire_heavy(Duration::ZERO)
        .expect("legacy resumes after pool release");
}

#[test]
fn verification_pool_unknown_legacy_lock_is_held_and_kernel_release_reclaims_only_its_slot() {
    let arena = TestArena::new();
    let pool = IndexCoordinator::open_verification(&arena.coord_root, 2).unwrap();
    let root_lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(pool.heavy_lock_path())
        .unwrap();
    root_lock.lock_exclusive().unwrap();
    let status = pool.heavy_pool_status().unwrap();
    assert_eq!(
        (status.used, status.available),
        (1, 0),
        "unknown legacy holder excludes the whole pool"
    );
    assert!(status
        .slots
        .iter()
        .any(|slot| slot.slot.is_none() && slot.status.held));
    root_lock.unlock().unwrap();
    let ready = arena.path("crash-ready");
    let mut parked = spawn_helper(
        "pool-crash",
        &[
            ("GWT_COORD_ROLE", "hold-verification-and-park".to_string()),
            arena.coord_env(),
            ("GWT_COORD_CAPACITY", "2".to_string()),
            ("GWT_COORD_VERIFY_TARGET", "pool-repo|crashed".to_string()),
            ("GWT_COORD_TTL_MS", "3600000".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(20));
    let live = verification_owner(&pool, "live");
    let live_lease = live.acquire_heavy(Duration::ZERO).unwrap();
    let live_id = live_lease.id().to_owned();
    parked.child.kill().unwrap();
    parked.child.wait().unwrap();
    let replacement = verification_owner(&pool, "replacement");
    let replacement_lease = replacement
        .acquire_heavy(Duration::ZERO)
        .expect("crashed slot is immediately reusable");
    let status = pool.heavy_pool_status().unwrap();
    assert_eq!(status.used, 2);
    assert!(status
        .slots
        .iter()
        .any(|slot| slot.status.lease_id.as_deref() == Some(&live_id)));
    assert!(status
        .slots
        .iter()
        .any(|slot| slot.status.lease_id.as_deref() == Some(replacement_lease.id())));
    assert!(pool
        .lease_events()
        .unwrap()
        .iter()
        .any(|event| event.reason.as_deref() == Some("holder lock released without settlement")));
}

// ---------------------------------------------------------------------------
// T-IDX-382: host-wide exclusion / coalesce / queue / waiter departure
// ---------------------------------------------------------------------------

#[test]
fn heavy_lease_is_host_wide_exclusive_across_processes() {
    let arena = TestArena::new();
    let ledger = arena.path("ledger.json");
    // Distinct targets across two repos and two worktrees: each becomes its
    // own job owner, but the heavy lease must still serialize host-wide
    // (FR-379: at most one model-loaded runner tree).
    let jobs = [
        ("job-a", "repo-a|files|wt-1"),
        ("job-b", "repo-a|issues|"),
        ("job-c", "repo-b|files|wt-2"),
    ];
    let mut children = Vec::new();
    for (label, target) in jobs {
        let result = arena.path(&format!("result-{label}"));
        children.push(spawn_helper(
            label,
            &[
                ("GWT_COORD_ROLE", "heavy-job".to_string()),
                arena.coord_env(),
                ("GWT_COORD_TARGET", target.to_string()),
                ("GWT_COORD_HOLD_MS", "250".to_string()),
                ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
                ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
            ],
        ));
    }
    for child in children {
        wait_success(child, Duration::from_secs(60));
    }
    for (label, _) in jobs {
        let result = arena.path(&format!("result-{label}"));
        assert_eq!(
            fs::read_to_string(&result).expect("read result"),
            "done",
            "job {label} must finish through the queued heavy lease"
        );
    }
    let (current, max) = read_counter(&ledger);
    assert_eq!(current, 0, "all heavy leases must be released");
    assert_eq!(
        max, 1,
        "heavy lease must never be held by more than one process host-wide"
    );
}

/// Issue #4169 AC-4: deferred worktrees keep FIFO order even when they
/// restart in reverse order while earlier claimants are between retries.
/// Worktree hashes also sort opposite to the required grant order.
#[test]
fn freed_heavy_lease_travels_the_queue_in_arrival_order() {
    assert_heavy_queue_arrival_order(None);
}

#[test]
fn verification_pool_preserves_reverse_retry_fifo_across_processes() {
    assert_heavy_queue_arrival_order(Some(2));
}

fn assert_heavy_queue_arrival_order(capacity: Option<usize>) {
    let arena = TestArena::new();
    let coordinator = match capacity {
        Some(capacity) => IndexCoordinator::open_verification(&arena.coord_root, capacity),
        None => IndexCoordinator::open(&arena.coord_root),
    }
    .expect("open coordinator");
    let order = arena.path("order.log");
    let spawn_queued = |label: &'static str, worktree: &'static str| {
        let mut envs = vec![
            ("GWT_COORD_ROLE", "queue-for-heavy".to_string()),
            arena.coord_env(),
            ("GWT_COORD_VERIFY_TARGET", format!("repo|{worktree}")),
            ("GWT_COORD_LABEL", label.to_string()),
            ("GWT_COORD_ORDER", order.to_string_lossy().into_owned()),
            (
                "GWT_COORD_MARKER",
                arena.path(&format!("retry-{label}")).display().to_string(),
            ),
            (
                "GWT_COORD_SIGNAL",
                arena
                    .path(&format!("release-{label}"))
                    .display()
                    .to_string(),
            ),
            (
                "GWT_COORD_RESULT",
                arena
                    .path(&format!("result-{label}"))
                    .to_string_lossy()
                    .into_owned(),
            ),
        ];
        if let Some(capacity) = capacity {
            envs.push(("GWT_COORD_CAPACITY", capacity.to_string()));
        }
        spawn_helper(label, &envs)
    };

    // This process holds the lease while three worktrees reserve their turns.
    let holder_key = TargetKey::verification("repo", "holder");
    let holder = expect_owner(
        coordinator
            .request_job(
                &holder_key,
                JobPriority::ManualRebuild,
                Duration::from_secs(20),
            )
            .expect("request holder job"),
    );
    let heavy = holder
        .acquire_heavy_with_ttl(Duration::from_secs(20), Duration::from_secs(300))
        .expect("hold the host-wide lease");

    // Keep the other slot occupied while the same three-process chronology
    // observes FIFO moving through the one slot released below.
    let pool_holder = capacity.map(|_| verification_owner(&coordinator, "fifo-pool-holder"));
    let _pool_lease = pool_holder
        .as_ref()
        .map(|guard| guard.acquire_heavy(Duration::ZERO).unwrap());

    for worktree in ["wt-c", "wt-b", "wt-a"] {
        coordinator
            .reserve_heavy(
                &TargetKey::verification("repo", worktree),
                JobPriority::ManualRebuild,
                Duration::from_secs(300),
                Some("deferred verification"),
            )
            .expect("reserve the deferred claimant's turn");
        std::thread::sleep(POLL);
    }
    let queue = coordinator.heavy_lease_status().unwrap().queue;
    assert_eq!(queue.len(), 3);
    assert!(queue
        .windows(2)
        .all(|pair| pair[0].queued_at_ms < pair[1].queued_at_ms));
    drop(heavy);

    // Reverse retry order deliberately exposes the former present-only check:
    // third must defer even though neither earlier claimant is polling yet.
    let third = spawn_queued("third", "wt-a");
    let third_retry = arena.path("retry-third");
    assert_eq!(
        read_when_published(&third_retry, Duration::from_secs(20)),
        "deferred"
    );
    let second = spawn_queued("second", "wt-b");
    let second_retry = arena.path("retry-second");
    assert_eq!(
        read_when_published(&second_retry, Duration::from_secs(20)),
        "deferred"
    );
    assert!(read_lines(&order).is_empty());

    let first = spawn_queued("first", "wt-c");
    poll_until(Duration::from_secs(60), || read_lines(&order) == ["first"]);

    fs::write(arena.path("release-first"), b"go").expect("release first");
    poll_until(Duration::from_secs(60), || {
        read_lines(&order) == ["first", "second"]
    });
    assert_eq!(
        read_lines(&order),
        ["first", "second"],
        "reverse retries must preserve reservation order"
    );

    fs::write(arena.path("release-second"), b"go").expect("release second");
    poll_until(Duration::from_secs(60), || {
        read_lines(&order) == ["first", "second", "third"]
    });
    fs::write(arena.path("release-third"), b"go").expect("release third");

    for child in [first, second, third] {
        wait_success(child, Duration::from_secs(120));
    }
    holder.complete(JobOutcome::Completed).expect("complete");
    assert_eq!(read_lines(&order), ["first", "second", "third"]);
}

#[test]
fn same_target_requests_coalesce_into_single_shared_build() {
    let arena = TestArena::new();
    let build_count = arena.path("build-count.json");
    let started = arena.path("owner-started");
    let target = "repo-a|files|wt-1";

    let owner = spawn_helper(
        "owner",
        &[
            ("GWT_COORD_ROLE", "own-until-waiters".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", target.to_string()),
            ("GWT_COORD_WAITERS", "2".to_string()),
            (
                "GWT_COORD_BUILD_COUNT",
                build_count.to_string_lossy().into_owned(),
            ),
            ("GWT_COORD_MARKER", started.to_string_lossy().into_owned()),
            (
                "GWT_COORD_RESULT",
                arena.path("result-owner").to_string_lossy().into_owned(),
            ),
        ],
    );
    wait_for_file(&started, Duration::from_secs(20));

    let joiners: Vec<HelperSpawn> = ["join-1", "join-2"]
        .into_iter()
        .map(|label| {
            spawn_helper(
                label,
                &[
                    ("GWT_COORD_ROLE", "join-target".to_string()),
                    arena.coord_env(),
                    ("GWT_COORD_TARGET", target.to_string()),
                    (
                        "GWT_COORD_BUILD_COUNT",
                        build_count.to_string_lossy().into_owned(),
                    ),
                    (
                        "GWT_COORD_RESULT",
                        arena
                            .path(&format!("result-{label}"))
                            .to_string_lossy()
                            .into_owned(),
                    ),
                ],
            )
        })
        .collect();

    wait_success(owner, Duration::from_secs(60));
    for joiner in joiners {
        wait_success(joiner, Duration::from_secs(60));
    }

    let (count, _) = read_counter(&build_count);
    assert_eq!(
        count, 1,
        "same-target concurrent requests must coalesce into one shared build"
    );
    for label in ["join-1", "join-2"] {
        let result =
            fs::read_to_string(arena.path(&format!("result-{label}"))).expect("read joiner result");
        assert!(
            result.contains("Completed"),
            "joiner {label} must receive the shared completed outcome, got {result}"
        );
    }
}

#[test]
fn waiter_departure_keeps_shared_job_running() {
    let arena = TestArena::new();
    let build_count = arena.path("build-count.json");
    let started = arena.path("owner-started");
    let saw_two = arena.path("owner-saw-two");
    let joined = arena.path("departing-joined");
    let depart_signal = arena.path("depart-now");
    let target = "repo-a|files|wt-1";

    let owner = spawn_helper(
        "owner",
        &[
            ("GWT_COORD_ROLE", "own-until-departure".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", target.to_string()),
            (
                "GWT_COORD_BUILD_COUNT",
                build_count.to_string_lossy().into_owned(),
            ),
            ("GWT_COORD_MARKER", started.to_string_lossy().into_owned()),
            ("GWT_COORD_MARKER2", saw_two.to_string_lossy().into_owned()),
            (
                "GWT_COORD_RESULT",
                arena.path("result-owner").to_string_lossy().into_owned(),
            ),
        ],
    );
    wait_for_file(&started, Duration::from_secs(20));

    let departing = spawn_helper(
        "departing",
        &[
            ("GWT_COORD_ROLE", "join-then-depart-on-signal".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", target.to_string()),
            ("GWT_COORD_MARKER", joined.to_string_lossy().into_owned()),
            (
                "GWT_COORD_SIGNAL",
                depart_signal.to_string_lossy().into_owned(),
            ),
            (
                "GWT_COORD_RESULT",
                arena
                    .path("result-departing")
                    .to_string_lossy()
                    .into_owned(),
            ),
        ],
    );
    let staying = spawn_helper(
        "staying",
        &[
            ("GWT_COORD_ROLE", "join-target".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", target.to_string()),
            (
                "GWT_COORD_BUILD_COUNT",
                build_count.to_string_lossy().into_owned(),
            ),
            (
                "GWT_COORD_RESULT",
                arena.path("result-staying").to_string_lossy().into_owned(),
            ),
        ],
    );

    // Owner sees both waiters, then one departs; the shared build must keep
    // running for the remaining waiter (AS-8).
    wait_for_file(&saw_two, Duration::from_secs(20));
    fs::write(&depart_signal, b"go").expect("write depart signal");
    wait_success(departing, Duration::from_secs(60));
    wait_success(owner, Duration::from_secs(60));
    wait_success(staying, Duration::from_secs(60));

    let (count, _) = read_counter(&build_count);
    assert_eq!(count, 1, "the shared build must run exactly once");
    let staying_result =
        fs::read_to_string(arena.path("result-staying")).expect("read staying result");
    assert!(
        staying_result.contains("Completed"),
        "remaining waiter must still receive the shared outcome, got {staying_result}"
    );
}

// ---------------------------------------------------------------------------
// SPEC #3576 T-001 / T-003 / T-006: verification as a heavy-lease claimant
// ---------------------------------------------------------------------------

#[test]
fn verification_serializes_against_index_jobs_host_wide() {
    let arena = TestArena::new();
    let ledger = arena.path("ledger.json");
    // Two index jobs across different repos plus two verification runs from
    // different worktrees. Every one of them owns a distinct target job, so
    // only the host-wide heavy lease can keep them from overlapping (FR-1:
    // the contended resource is host CPU, not the repository).
    let mut children = Vec::new();
    for (label, target) in [
        ("index-a", "repo-a|files|wt-1"),
        ("index-b", "repo-b|issues|"),
    ] {
        children.push(spawn_helper(
            label,
            &[
                ("GWT_COORD_ROLE", "heavy-job".to_string()),
                arena.coord_env(),
                ("GWT_COORD_TARGET", target.to_string()),
                ("GWT_COORD_HOLD_MS", "250".to_string()),
                ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
                (
                    "GWT_COORD_RESULT",
                    arena
                        .path(&format!("result-{label}"))
                        .to_string_lossy()
                        .into_owned(),
                ),
            ],
        ));
    }
    for (label, target) in [("verify-a", "repo-a|wt-1"), ("verify-b", "repo-b|wt-9")] {
        children.push(spawn_helper(
            label,
            &[
                ("GWT_COORD_ROLE", "verification-job".to_string()),
                arena.coord_env(),
                ("GWT_COORD_VERIFY_TARGET", target.to_string()),
                ("GWT_COORD_HOLD_MS", "250".to_string()),
                ("GWT_COORD_TTL_MS", "120000".to_string()),
                ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
                (
                    "GWT_COORD_RESULT",
                    arena
                        .path(&format!("result-{label}"))
                        .to_string_lossy()
                        .into_owned(),
                ),
            ],
        ));
    }
    for child in children {
        wait_success(child, Duration::from_secs(90));
    }
    for label in ["index-a", "index-b", "verify-a", "verify-b"] {
        assert_eq!(
            fs::read_to_string(arena.path(&format!("result-{label}"))).expect("read result"),
            "done",
            "claimant {label} must finish through the queued heavy lease"
        );
    }
    let (current, max) = read_counter(&ledger);
    assert_eq!(current, 0, "all heavy leases must be released");
    assert_eq!(
        max, 1,
        "verification and index jobs must never hold the heavy lease at the same time"
    );

    // FR-5: acquire / release are recorded per lease id.
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let events = coordinator.lease_events().expect("read lease events");
    let released: Vec<_> = events
        .iter()
        .filter(|event| event.kind == LeaseEventKind::Released)
        .collect();
    assert_eq!(
        released.len(),
        2,
        "both verification leases must record an explicit release: {events:?}"
    );
    assert!(
        events
            .iter()
            .filter(|event| event.kind == LeaseEventKind::Acquired)
            .count()
            >= 2,
        "verification acquisitions must be recorded: {events:?}"
    );
}

#[test]
fn verification_lease_holds_its_target_job_lock() {
    let arena = TestArena::new();
    let ready = arena.path("verify-ready");
    let key = TargetKey::verification("repo-a", "wt-1");

    let mut parked = spawn_helper(
        "verify-holder",
        &[
            ("GWT_COORD_ROLE", "hold-verification-and-park".to_string()),
            arena.coord_env(),
            ("GWT_COORD_VERIFY_TARGET", "repo-a|wt-1".to_string()),
            ("GWT_COORD_TTL_MS", "120000".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(30));

    // Lock order target job -> heavy (FR-392 / FR-2b): holding the heavy
    // lease implies the verification target job is still owned, so a
    // same-key claimant joins instead of taking a second target slot.
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    match coordinator
        .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(5))
        .expect("request verification job")
    {
        JobAdmission::Joined(waiter) => drop(waiter),
        JobAdmission::Owner(_) => {
            let _ = parked.child.kill();
            panic!("verification lease must keep its target job lock held");
        }
    }

    let status = coordinator
        .heavy_lease_status()
        .expect("read heavy lease status");
    assert!(status.held, "the verification lease must read as held");
    assert_eq!(
        status.target.as_deref(),
        Some(key.file_stem().as_str()),
        "status must name the verification claimant"
    );
    assert!(
        !status.expired,
        "a lease inside its TTL must not read as expired"
    );
    assert!(
        status.remaining_ms.is_some_and(|remaining| remaining > 0),
        "status must report the remaining TTL, got {:?}",
        status.remaining_ms
    );

    parked.child.kill().expect("kill verification holder");
    let _ = parked.child.wait();
}

#[test]
fn killed_verification_owner_releases_lease_before_ttl_expiry() {
    let arena = TestArena::new();
    let ready = arena.path("verify-ready");
    let key = TargetKey::verification("repo-a", "wt-1");

    let mut parked = spawn_helper(
        "verify-holder",
        &[
            ("GWT_COORD_ROLE", "hold-verification-and-park".to_string()),
            arena.coord_env(),
            ("GWT_COORD_VERIFY_TARGET", "repo-a|wt-1".to_string()),
            // A TTL far beyond the test: only the kernel auto-release can
            // hand the lease over (the pre-existing T-IDX-383 guarantee must
            // survive the TTL addition).
            ("GWT_COORD_TTL_MS", "3600000".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(30));
    parked.child.kill().expect("kill verification holder");
    let _ = parked.child.wait();

    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let orphan = coordinator.lease_events().unwrap().pop().unwrap();
    let guard = match coordinator
        .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(10))
        .expect("request verification job after kill")
    {
        JobAdmission::Owner(guard) => guard,
        JobAdmission::Joined(_) => panic!("dead verification owner must not hold the target job"),
    };
    let lease = guard
        .acquire_heavy_with_ttl(Duration::from_secs(10), Duration::from_secs(60))
        .expect("verification lease after owner kill");
    assert_eq!(
        coordinator
            .heavy_lease_status()
            .unwrap()
            .lease_id
            .as_deref(),
        Some(lease.id()),
        "status must preserve the new holder's ticket"
    );
    lease.release().expect("release recovered lease");
    assert!(!coordinator.heavy_lease_status().unwrap().held);
    let events = coordinator.lease_events().unwrap();
    let recovered: Vec<_> = events
        .iter()
        .filter(|event| event.lease_id == orphan.lease_id && event.kind == LeaseEventKind::Released)
        .collect();
    assert_eq!(recovered.len(), 1, "orphan recovery must be recorded once");
    assert_eq!(
        recovered[0].reason.as_deref(),
        Some("holder lock released without settlement")
    );
    assert_eq!(events.len(), 4, "normal release must not be recorded twice");
    guard
        .complete(JobOutcome::Completed)
        .expect("complete recovered job");
}

#[test]
fn status_recovers_killed_verification_ticket_once() {
    let arena = TestArena::new();
    let ready = arena.path("verify-ready");
    let mut parked = spawn_helper(
        "verify-holder",
        &[
            ("GWT_COORD_ROLE", "hold-verification-and-park".to_string()),
            arena.coord_env(),
            ("GWT_COORD_VERIFY_TARGET", "repo-a|wt-1".to_string()),
            ("GWT_COORD_TTL_MS", "3600000".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(30));
    let coordinator = IndexCoordinator::open(&arena.coord_root).unwrap();
    let live = coordinator.heavy_lease_status().unwrap();
    let ticket = fs::read(coordinator.heavy_ticket_path()).unwrap();
    assert!(live.held);
    assert_eq!(coordinator.lease_events().unwrap().len(), 1);

    parked.child.kill().expect("kill verification holder");
    let _ = parked.child.wait();
    assert!(!coordinator.heavy_lease_status().unwrap().held);
    assert!(!coordinator.heavy_ticket_path().exists());
    assert!(!coordinator.heavy_lease_status().unwrap().held);
    let events = coordinator.lease_events().unwrap();
    assert_eq!(events.len(), 2, "status must settle the orphan only once");
    assert_eq!(events[1].lease_id, live.lease_id.unwrap());
    assert_eq!(events[1].kind, LeaseEventKind::Released);
    assert_eq!(
        events[1].reason.as_deref(),
        Some("holder lock released without settlement")
    );

    // A holder can also die between appending its terminal event and
    // removing the ticket. Recover that residue without a second event.
    fs::write(coordinator.heavy_ticket_path(), ticket).unwrap();
    assert!(!coordinator.heavy_lease_status().unwrap().held);
    assert!(!coordinator.heavy_ticket_path().exists());
    assert_eq!(coordinator.lease_events().unwrap().len(), 2);
}

// ---------------------------------------------------------------------------
// Issue #4470: a lease whose holder is gone must not read as held
// ---------------------------------------------------------------------------

/// Publish a holder's target-job state directly, so a test can place the
/// residue a finished or killed holder leaves behind.
fn write_holder_state(path: &Path, owner: &OwnerIdentity, status: &str) {
    fs::create_dir_all(path.parent().expect("state parent")).expect("create state dir");
    let state = serde_json::json!({
        "schema_version": COORDINATOR_SCHEMA_VERSION,
        "epoch": 16,
        "status": status,
        "owner": { "pid": owner.pid, "start_id": owner.start_id },
        "priority": "manual-rebuild",
        "updated_at_ms": now_ms(),
    });
    fs::write(path, serde_json::to_vec(&state).expect("state json")).expect("write state");
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64
}

/// Write the ticket of a verification holder that took the lease `held_for`
/// ago with a TTL of `ttl`.
fn write_verification_ticket(
    path: &Path,
    target: &TargetKey,
    owner: &OwnerIdentity,
    held_for: Duration,
    ttl: Duration,
) {
    let acquired_at_ms = now_ms().saturating_sub(held_for.as_millis() as u64);
    let ticket = Ticket {
        schema_version: COORDINATOR_SCHEMA_VERSION,
        target: target.file_stem(),
        priority: JobPriority::ManualRebuild,
        owner: owner.clone(),
        acquired_at_ms,
        lease_id: Some("lease-4470".to_string()),
        expires_at_ms: Some(acquired_at_ms.saturating_add(ttl.as_millis() as u64)),
        ttl_renewed: None,
        holder_nice: None,
        holder_spawn_host: None,
        holder_context: None,
    };
    fs::write(path, serde_json::to_vec(&ticket).expect("ticket json")).expect("write ticket");
}

/// A descriptor that keeps `heavy.lock` locked after its holder is gone.
///
/// `O_CLOEXEC` closes an inherited lock descriptor at `exec`, not at `fork`,
/// so a child forked out of a lease holder keeps the `flock` alive for that
/// window — the coordinator's own release tests measure it. While it lasts,
/// the kernel probe reads contended although nothing is verifying.
fn phantom_lock(path: &Path) -> fs::File {
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .expect("open heavy lock");
    FileExt::lock_exclusive(&file).expect("hold the phantom lock");
    file
}

/// Issue #4470 AC-1 / AC-4: a holder that published a terminal job status is
/// finished. Reporting its ticket's TTL remainder as "held" sent waiters into
/// a 25-minute wait for a lease nobody was using.
#[test]
fn completed_holder_is_not_reported_as_a_held_lease() {
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let key = TargetKey::verification("repo-a", "wt-1");
    let owner = OwnerIdentity::current();
    let phantom = phantom_lock(&coordinator.heavy_lock_path());
    write_verification_ticket(
        &coordinator.heavy_ticket_path(),
        &key,
        &owner,
        Duration::from_secs(20 * 60),
        Duration::from_secs(45 * 60),
    );
    write_holder_state(&coordinator.target_state_path(&key), &owner, "completed");

    let status = coordinator.heavy_lease_status().expect("read lease status");
    assert!(
        !status.held,
        "a holder that published `completed` must not read as holding the lease: {status:?}"
    );
    assert!(status.holder_stale, "{status:?}");
    assert_eq!(status.holder_job_status, Some(JobStatus::Completed));
    assert_eq!(
        status.remaining_ms, None,
        "residue has no TTL worth waiting out: {status:?}"
    );

    // The descriptor closes exactly as `exec` closes an inherited one. The
    // waiter must then take the lease on its first attempt, not after the
    // ticket's 45-minute TTL lapses.
    drop(phantom);
    let guard = expect_owner(
        coordinator
            .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(5))
            .expect("request verification job"),
    );
    guard
        .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(60))
        .expect("acquire must not wait behind a completed holder");
}

/// Issue #4470 AC-2 / AC-4: the holder's PID is the other half. A refusal
/// naming a process that no longer exists still counted down its full TTL.
#[test]
fn dead_holder_pid_is_not_reported_as_a_held_lease() {
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let key = TargetKey::verification("repo-a", "wt-1");
    // A reaped process: its PID is gone for good, unlike an invented number.
    let mut exited = spawn_helper(
        "exit-now",
        &[
            ("GWT_COORD_ROLE", "exit-now".to_string()),
            arena.coord_env(),
        ],
    );
    let dead_pid = exited.child.id();
    exited.child.wait().expect("reap the helper");
    let owner = OwnerIdentity {
        pid: dead_pid,
        start_id: "dead-holder".to_string(),
    };
    let phantom = phantom_lock(&coordinator.heavy_lock_path());
    write_verification_ticket(
        &coordinator.heavy_ticket_path(),
        &key,
        &owner,
        Duration::from_secs(20 * 60),
        Duration::from_secs(45 * 60),
    );
    // Killed mid-run: the job state still says `running`, so liveness is the
    // only thing that can tell this residue from a working holder.
    write_holder_state(&coordinator.target_state_path(&key), &owner, "running");

    let status = coordinator.heavy_lease_status().expect("read lease status");
    assert!(
        !status.held,
        "a holder whose process is gone must not read as holding the lease: {status:?}"
    );
    assert!(status.holder_stale, "{status:?}");
    assert_eq!(status.holder_alive, Some(false));
    assert_eq!(
        status.remaining_ms, None,
        "residue has no TTL worth waiting out: {status:?}"
    );

    drop(phantom);
    let guard = expect_owner(
        coordinator
            .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(5))
            .expect("request verification job"),
    );
    guard
        .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(60))
        .expect("acquire must not wait behind a dead holder");
}

// ---------------------------------------------------------------------------
// Issue #4140: a background index job must not starve heavy verification
// ---------------------------------------------------------------------------

/// How long a verification claimant may wait behind a running index job
/// before the wait is treated as starvation. The reported failure had a
/// 30-minute hold with no yield at all; anything inside this budget is a
/// handover, not a stall.
const VERIFICATION_HANDOVER_BUDGET: Duration = Duration::from_secs(20);

/// AC-2 / AC-5: while the issues index job runs, a `verify.run`-shaped
/// claimant must get the host-wide lease within a bounded time — the index
/// job hands it back instead of finishing first.
#[test]
fn issues_index_job_yields_the_heavy_lease_to_a_waiting_verification_run() {
    let arena = TestArena::new();
    let ready = arena.path("issues-index-ready");
    let stop = arena.path("issues-index-stop");
    let result = arena.path("issues-index-result");

    let holder = spawn_helper(
        "issues-index",
        &[
            ("GWT_COORD_ROLE", "issues-index-hold-heavy".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", "repo-a|issues|".to_string()),
            // Far beyond this test: only preemption can hand the lease over,
            // so a pass cannot be the hold cap firing by accident.
            ("GWT_COORD_TTL_MS", "600000".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
            ("GWT_COORD_SIGNAL", stop.to_string_lossy().into_owned()),
            ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(30));

    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let key = TargetKey::verification("repo-a", "wt-1");
    let guard = match coordinator
        .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(10))
        .expect("request verification job")
    {
        JobAdmission::Owner(guard) => guard,
        JobAdmission::Joined(_) => panic!("the index job must not own the verification target"),
    };
    let started = Instant::now();
    let lease = guard
        .acquire_heavy_with_ttl(VERIFICATION_HANDOVER_BUDGET, Duration::from_secs(60))
        .unwrap_or_else(|err| {
            let _ = fs::write(&stop, b"stop");
            panic!(
                "a running index job must hand the heavy lease to verification within {:?}: {err}",
                VERIFICATION_HANDOVER_BUDGET
            )
        });
    let waited = started.elapsed();

    // The index job is still running: it released the lease rather than
    // finishing, which is the whole point of the yield.
    assert!(!stop.exists(), "the index job must still be running");
    // The lease is released before the reason is written, so the winner can
    // be here first; the reason is what the assertion is about, not the
    // ordering of two independent writes.
    assert_eq!(
        read_when_published(&result, Duration::from_secs(10)),
        HeavyYieldReason::Preempted.as_str(),
        "the index job must record that it was preempted after waiting {waited:?}"
    );

    lease.release().expect("release verification lease");
    guard
        .complete(JobOutcome::Completed)
        .expect("complete verification job");
    fs::write(&stop, b"stop").expect("signal the index job to finish");
    wait_success(holder, Duration::from_secs(30));
}

/// AC-1: with nobody queued behind it, the index job still may not hold the
/// host lease indefinitely — the hold cap bounds it and it hands the lease
/// back while its own job keeps running.
#[test]
fn issues_index_job_releases_the_heavy_lease_when_its_hold_cap_lapses() {
    let arena = TestArena::new();
    let ready = arena.path("issues-index-ready");
    let stop = arena.path("issues-index-stop");
    let result = arena.path("issues-index-result");

    let holder = spawn_helper(
        "issues-index-capped",
        &[
            ("GWT_COORD_ROLE", "issues-index-hold-heavy".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", "repo-a|issues|".to_string()),
            ("GWT_COORD_TTL_MS", "1000".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
            ("GWT_COORD_SIGNAL", stop.to_string_lossy().into_owned()),
            ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(30));

    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    poll_until(Duration::from_secs(30), || {
        !coordinator
            .heavy_lease_status()
            .expect("read heavy lease status")
            .held
    });
    assert!(
        !stop.exists(),
        "the cap must fire while the index job is still running"
    );
    assert_eq!(
        read_when_published(&result, Duration::from_secs(10)),
        HeavyYieldReason::CapReached.as_str(),
    );

    fs::write(&stop, b"stop").expect("signal the index job to finish");
    wait_success(holder, Duration::from_secs(30));
}

// ---------------------------------------------------------------------------
// SPEC #1939 Phase 71 T-IDX-436 / AS-30 / SC-065: search heavy admission
// ---------------------------------------------------------------------------

/// AS-30 / SC-065: "build と `search-multi` が同時に要求されても model load /
/// document encode / query encode を行う logical runner tree は host 全体で
/// 最大 1 本である". Query encoding loads the same model as a build, so a
/// search claimant must serialize on the same host-wide ledger.
#[test]
fn concurrent_build_and_search_never_load_models_at_the_same_time() {
    let arena = TestArena::new();
    let ledger = arena.path("ledger.json");
    let mut children = Vec::new();

    for (label, target) in [
        ("build-a", "repo-a|files|wt-1"),
        ("build-b", "repo-a|issues|"),
    ] {
        children.push(spawn_helper(
            label,
            &[
                ("GWT_COORD_ROLE", "heavy-job".to_string()),
                arena.coord_env(),
                ("GWT_COORD_TARGET", target.to_string()),
                ("GWT_COORD_HOLD_MS", "250".to_string()),
                ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
                (
                    "GWT_COORD_RESULT",
                    arena
                        .path(&format!("result-{label}"))
                        .to_string_lossy()
                        .into_owned(),
                ),
            ],
        ));
    }
    for (label, target) in [("search-a", "repo-a|wt-1"), ("search-b", "repo-a|wt-2")] {
        children.push(spawn_helper(
            label,
            &[
                ("GWT_COORD_ROLE", "search-heavy".to_string()),
                arena.coord_env(),
                ("GWT_COORD_SEARCH_TARGET", target.to_string()),
                ("GWT_COORD_HOLD_MS", "250".to_string()),
                ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
                (
                    "GWT_COORD_RESULT",
                    arena
                        .path(&format!("result-{label}"))
                        .to_string_lossy()
                        .into_owned(),
                ),
            ],
        ));
    }

    for child in children {
        wait_success(child, Duration::from_secs(60));
    }
    for label in ["build-a", "build-b", "search-a", "search-b"] {
        assert_eq!(
            fs::read_to_string(arena.path(&format!("result-{label}"))).expect("read result"),
            "done",
            "claimant {label} must finish through the queued heavy lease"
        );
    }
    let (current, max) = read_counter(&ledger);
    assert_eq!(current, 0, "all heavy leases must be released");
    assert_eq!(
        max, 1,
        "a query encode and a document build must never hold the heavy lease at once"
    );
}

/// AS-30 / SC-065: "interactive search は最大 16 document 境界で background を
/// yield させ" — a running background build must hand the lease to an
/// interactive search inside the published admission deadline.
#[test]
fn background_index_job_yields_the_heavy_lease_to_an_interactive_search() {
    let arena = TestArena::new();
    let ready = arena.path("index-ready");
    let stop = arena.path("index-stop");
    let result = arena.path("index-result");

    let holder = spawn_helper(
        "background-index",
        &[
            ("GWT_COORD_ROLE", "issues-index-hold-heavy".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", "repo-a|files|wt-1".to_string()),
            // Far beyond this test: only preemption can hand the lease over,
            // so a pass cannot be the hold cap firing by accident.
            ("GWT_COORD_TTL_MS", "600000".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
            ("GWT_COORD_SIGNAL", stop.to_string_lossy().into_owned()),
            ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(30));

    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let key = TargetKey::search("repo-b", Some("wt-2"));
    let started = Instant::now();
    let lease = coordinator
        .acquire_interactive_search_heavy(&key, INTERACTIVE_SEARCH_ADMISSION_DEADLINE)
        .unwrap_or_else(|err| {
            let _ = fs::write(&stop, b"stop");
            panic!(
                "a running background build must hand the heavy lease to an \
                 interactive search within {INTERACTIVE_SEARCH_ADMISSION_DEADLINE:?}: {err}"
            )
        });
    let waited = started.elapsed();

    assert!(!stop.exists(), "the background build must still be running");
    assert_eq!(
        read_when_published(&result, Duration::from_secs(10)),
        HeavyYieldReason::Preempted.as_str(),
        "the background build must record that an interactive search preempted \
         it after waiting {waited:?}"
    );

    lease.release().expect("release search lease");
    fs::write(&stop, b"stop").expect("signal the background build to finish");
    wait_success(holder, Duration::from_secs(30));
}

/// AS-30 edge case: "interactive search が連続しても burst 上限後に background
/// continuation へ slot を与え" — the interactive exemption is bounded, and a
/// non-interactive grant resets it.
#[test]
fn interactive_heavy_burst_is_bounded_and_reset_by_a_background_grant() {
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let key = TargetKey::search("repo-a", Some("wt-1"));

    assert!(
        !coordinator
            .interactive_burst_exhausted()
            .expect("read burst state"),
        "a fresh coordinator must not make the first search stand aside"
    );

    for grant in 1..=MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS {
        coordinator
            .acquire_interactive_search_heavy(&key, Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("interactive grant {grant} must be admitted: {err}"))
            .release()
            .expect("release search lease");
    }
    assert!(
        coordinator
            .interactive_burst_exhausted()
            .expect("read burst state"),
        "the interactive exemption must be spent after \
         {MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS} consecutive grants"
    );

    let build_key = TargetKey::worktree("repo-a", "files", "wt-1");
    let guard = expect_owner(
        coordinator
            .request_job(&build_key, JobPriority::Background, Duration::from_secs(5))
            .expect("request background job"),
    );
    guard
        .acquire_heavy(Duration::from_secs(5))
        .expect("background grant")
        .release()
        .expect("release background lease");
    guard
        .complete(JobOutcome::Completed)
        .expect("complete background job");

    assert!(
        !coordinator
            .interactive_burst_exhausted()
            .expect("read burst state"),
        "a background grant must restart the interactive burst budget"
    );
}

/// AS-30 edge case, cross-process half. Both halves of "starves neither side"
/// in one run: once the burst is spent a queued background continuation is
/// served *ahead of* a contending interactive search, and that same search is
/// then served straight after — the cap costs it one turn, not its session.
///
/// **This is the regression pin for the stand-aside livelock.** The burst cap
/// makes the search yield its exemption; if only that side yields, the queued
/// background job still defers *back* to the search (interactive outranks it),
/// so neither takes the free lease. Both arms must read the same burst budget.
///
/// The search contends from its own thread with a long deadline, so the
/// assertion is about a claimant that never gets served rather than one that
/// is merely slow: under the one-sided rule `background-granted` never appears
/// no matter how long the window is. Verified RED — with the one-sided version
/// this failed at "the queued background continuation must have taken the
/// slot" while every other test in this file passed.
#[test]
fn spent_interactive_burst_serves_the_queued_background_job_then_the_search() {
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let search_key = TargetKey::search("repo-a", Some("wt-1"));

    // Spend the burst while the lease is free.
    for _ in 0..MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS {
        coordinator
            .acquire_interactive_search_heavy(&search_key, Duration::from_secs(5))
            .expect("interactive grant inside the burst")
            .release()
            .expect("release search lease");
    }

    // Hold the lease so the background claimant queues instead of racing.
    let held = coordinator
        .acquire_interactive_search_heavy(&search_key, Duration::from_secs(5))
        .expect("hold the lease while the background claimant queues");

    let granted = arena.path("background-granted");
    let background = spawn_helper(
        "queued-background",
        &[
            ("GWT_COORD_ROLE", "background-heavy-claim".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", "repo-a|files|wt-1".to_string()),
            ("GWT_COORD_HOLD_MS", "750".to_string()),
            ("GWT_COORD_MARKER", granted.to_string_lossy().into_owned()),
            (
                "GWT_COORD_RESULT",
                arena
                    .path("result-background")
                    .to_string_lossy()
                    .into_owned(),
            ),
        ],
    );
    poll_until(Duration::from_secs(30), || {
        coordinator
            .heavy_lease_status()
            .expect("read heavy lease status")
            .pending
            >= 1
    });

    // A search contends for the whole window, so the background claimant has
    // to get in past a live interactive registration rather than into an idle
    // host. This is the half a one-sided stand-aside deadlocks.
    let coord_root = arena.coord_root.clone();
    let contending_key = search_key.clone();
    let searcher = std::thread::spawn(move || {
        let coordinator = IndexCoordinator::open(&coord_root).expect("open coordinator: searcher");
        coordinator.acquire_interactive_search_heavy(&contending_key, Duration::from_secs(20))
    });

    held.release().expect("release the held search lease");

    wait_for_file(&granted, Duration::from_secs(20));

    // ...and the search that stood aside is served right after, so the cap
    // never turns into starvation in the other direction.
    let lease = searcher
        .join()
        .expect("searcher thread panicked")
        .expect("the search that stood aside must still be served");
    lease.release().expect("release the search lease");

    wait_success(background, Duration::from_secs(30));
}

/// AS-30 / FR-418 end to end: sustained interactive search traffic and a
/// background index worker must **both** make progress on the same host.
///
/// The searches run back to back with no pause, which is the shape that
/// starves background work without a cap: an interactive claimant never
/// defers, so it re-takes the lease long before a 25 ms poll notices it was
/// free. The cap is what converts that into a turn for the background worker
/// every `MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS` grants — and the searches
/// must all still be served, so the cap is a fairness rule and not a stall.
#[test]
fn sustained_interactive_traffic_and_background_index_work_both_progress() {
    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let search_key = TargetKey::search("repo-a", Some("wt-1"));
    let ledger = arena.path("background-grants.json");
    let ready = arena.path("background-ready");
    let stop = arena.path("background-stop");

    let background = spawn_helper(
        "background-worker",
        &[
            ("GWT_COORD_ROLE", "background-heavy-loop".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", "repo-a|files|wt-1".to_string()),
            ("GWT_COORD_LEDGER", ledger.to_string_lossy().into_owned()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
            ("GWT_COORD_SIGNAL", stop.to_string_lossy().into_owned()),
            (
                "GWT_COORD_RESULT",
                arena
                    .path("result-background-loop")
                    .to_string_lossy()
                    .into_owned(),
            ),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(30));
    let (baseline, _) = read_counter(&ledger);

    // Three full bursts with a live background waiter at each release.
    // The helper drops its pending registration between jobs; its ready
    // marker alone does not prove sustained contention. Hold each search
    // lease until that background worker has queued its next attempt.
    let rounds = 3 * MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS;
    for round in 1..=rounds {
        let lease = coordinator
            .acquire_interactive_search_heavy(&search_key, Duration::from_secs(20))
            .unwrap_or_else(|err| {
                let _ = fs::write(&stop, b"stop");
                panic!("interactive search {round}/{rounds} must still be served: {err}")
            });
        poll_until(Duration::from_secs(20), || {
            coordinator
                .heavy_lease_status()
                .expect("read queued background waiter")
                .pending
                >= 1
        });
        lease.release().expect("release search lease");
    }

    let (after, _) = read_counter(&ledger);
    fs::write(&stop, b"stop").expect("signal the background worker to finish");
    wait_success(background, Duration::from_secs(60));

    let background_turns = after - baseline;
    assert!(
        background_turns >= 2,
        "background index work must keep getting turns under sustained search \
         traffic: {rounds} searches yielded only {background_turns} background \
         grants (cap is {MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS})"
    );
}

// ---------------------------------------------------------------------------
// T-IDX-383: fault injection (owner kill / stale ticket / crash before spawn
// / PID reuse)
// ---------------------------------------------------------------------------

#[test]
fn killed_heavy_owner_releases_locks_for_next_claimant() {
    let arena = TestArena::new();
    let ready = arena.path("owner-ready");
    let target = TargetKey::worktree("repo-a", "files", "wt-1");

    let mut parked = spawn_helper(
        "parked-owner",
        &[
            ("GWT_COORD_ROLE", "hold-heavy-and-park".to_string()),
            arena.coord_env(),
            ("GWT_COORD_TARGET", "repo-a|files|wt-1".to_string()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(20));
    parked.child.kill().expect("kill parked owner");
    let _ = parked.child.wait();

    // Kernel locks must auto-release with the dead owner; the next claimant
    // recovers without manual cleanup (T-IDX-383).
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let admission = coordinator
        .request_job(&target, JobPriority::Background, Duration::from_secs(10))
        .expect("request job after owner kill");
    let guard = match admission {
        JobAdmission::Owner(guard) => guard,
        JobAdmission::Joined(_) => panic!("dead owner must not hold the target job"),
    };
    let heavy = guard
        .acquire_heavy(Duration::from_secs(10))
        .expect("heavy lease after owner kill");
    drop(heavy);
    guard
        .complete(JobOutcome::Completed)
        .expect("complete recovered job");
}

#[test]
fn stale_ticket_without_lock_does_not_block_claimant() {
    let arena = TestArena::new();
    let target = TargetKey::worktree("repo-a", "files", "wt-1");
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");

    // Obtain a real-but-dead PID (crash before spawn / stale metadata).
    let dead = spawn_helper(
        "dead-pid",
        &[
            ("GWT_COORD_ROLE", "exit-now".to_string()),
            arena.coord_env(),
        ],
    );
    let dead_pid = dead.child.id();
    wait_success(dead, Duration::from_secs(30));

    write_stale_ticket(
        &coordinator.target_ticket_path(&target),
        &target,
        dead_pid,
        "stale-start-id",
    );
    write_stale_ticket(
        &coordinator.heavy_ticket_path(),
        &target,
        dead_pid,
        "stale-start-id",
    );

    let admission = coordinator
        .request_job(&target, JobPriority::Background, Duration::from_secs(2))
        .expect("stale ticket must not block admission");
    let guard = match admission {
        JobAdmission::Owner(guard) => guard,
        JobAdmission::Joined(_) => panic!("stale ticket must not look like a live owner"),
    };
    let heavy = guard
        .acquire_heavy(Duration::from_secs(2))
        .expect("stale heavy ticket must not block the lease");
    drop(heavy);
    guard
        .complete(JobOutcome::Completed)
        .expect("complete after stale-ticket recovery");
}

#[test]
fn pid_reuse_ticket_with_live_pid_is_treated_as_stale() {
    let arena = TestArena::new();
    let target = TargetKey::repo_shared("repo-a", "issues");
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");

    // PID reuse equivalent: the ticket names this very-much-alive process,
    // but with a different process start identity. Since no kernel lock is
    // held, the claimant must proceed (kernel lock is the only truth).
    write_stale_ticket(
        &coordinator.target_ticket_path(&target),
        &target,
        std::process::id(),
        "some-other-process-start",
    );
    write_stale_ticket(
        &coordinator.heavy_ticket_path(),
        &target,
        std::process::id(),
        "some-other-process-start",
    );

    let admission = coordinator
        .request_job(&target, JobPriority::Background, Duration::from_secs(2))
        .expect("pid-reuse ticket must not block admission");
    let guard = match admission {
        JobAdmission::Owner(guard) => guard,
        JobAdmission::Joined(_) => panic!("pid-reuse ticket must be treated as stale"),
    };
    let heavy = guard
        .acquire_heavy(Duration::from_secs(2))
        .expect("pid-reuse heavy ticket must not block the lease");
    drop(heavy);
    guard
        .complete(JobOutcome::Completed)
        .expect("complete after pid-reuse recovery");
}

// ---------------------------------------------------------------------------
// SPEC #1939 Phase 71 T-IDX-434: deterministic Refresh Broker contract
// ---------------------------------------------------------------------------

const REFRESH_QUIET_PERIOD: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct ManualRefreshBrokerClock {
    now_millis: AtomicU64,
}

impl ManualRefreshBrokerClock {
    fn new(now_millis: u64) -> Self {
        Self {
            now_millis: AtomicU64::new(now_millis),
        }
    }

    fn advance(&self, duration: Duration) {
        let millis = u64::try_from(duration.as_millis()).expect("test duration fits u64 millis");
        self.now_millis.fetch_add(millis, Ordering::SeqCst);
    }
}

impl RefreshBrokerClock for ManualRefreshBrokerClock {
    fn now_millis(&self) -> u64 {
        self.now_millis.load(Ordering::SeqCst)
    }
}

fn open_refresh_broker(arena: &TestArena) -> (RefreshBroker, Arc<ManualRefreshBrokerClock>) {
    let clock = Arc::new(ManualRefreshBrokerClock::new(10_000));
    let broker = RefreshBroker::open_with_clock(
        arena.path("refresh-broker"),
        REFRESH_QUIET_PERIOD,
        clock.clone(),
    )
    .expect("open refresh broker");
    (broker, clock)
}

fn file_scopes() -> [RefreshScope; 2] {
    [RefreshScope::Files, RefreshScope::FilesDocs]
}

fn base_refresh_target(repo_hash: impl Into<String>) -> RefreshTarget {
    RefreshTarget::base(repo_hash, file_scopes())
}

fn overlay_refresh_target(
    repo_hash: impl Into<String>,
    worktree_hash: impl Into<String>,
) -> RefreshTarget {
    RefreshTarget::overlay(repo_hash, worktree_hash, file_scopes())
}

fn refresh_intent(
    target: RefreshTarget,
    desired_epoch: u64,
    desired_snapshot: impl Into<String>,
    priority: JobPriority,
    reason: RefreshReason,
) -> RefreshIntent {
    RefreshIntent {
        protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
        target,
        desired_epoch,
        desired_snapshot: desired_snapshot.into(),
        priority,
        reason,
        resource_class: RefreshResourceClass::Embedding,
    }
}

fn dirty_refresh_intent(target: RefreshTarget, desired_epoch: u64) -> RefreshIntent {
    refresh_intent(
        target,
        desired_epoch,
        format!("snapshot-{desired_epoch}"),
        JobPriority::Background,
        RefreshReason::DirtyEvent,
    )
}

fn recursive_file_bytes(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn visit(root: &Path, directory: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(directory)
            .expect("read broker state directory")
            .map(|entry| entry.expect("read broker state entry"))
            .collect();
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            let path = entry.path();
            let file_type = entry.file_type().expect("read broker entry type");
            if file_type.is_dir() {
                visit(root, &path, files);
            } else if file_type.is_file() {
                files.push((
                    path.strip_prefix(root)
                        .expect("broker entry below root")
                        .to_path_buf(),
                    fs::read(&path).expect("read broker state bytes"),
                ));
            }
        }
    }

    let mut files = Vec::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn refresh_broker_coalesces_one_thousand_quiet_events_to_latest_snapshot_and_deadline() {
    let arena = TestArena::new();
    let (broker, clock) = open_refresh_broker(&arena);
    let target = overlay_refresh_target("repo-a", "wt-1");
    // test-hygiene: allow-short-duration One tick of the injected broker clock; no real time passes.
    let tick = Duration::from_millis(1);

    for epoch in 1..=1_000 {
        broker
            .submit(dirty_refresh_intent(target.clone(), epoch))
            .expect("submit dirty refresh intent");
        if epoch < 1_000 {
            clock.advance(tick);
        }
    }
    let last_event_at = clock.now_millis();
    let stale_delay = Duration::from_secs(10);
    clock.advance(stale_delay);
    broker
        .submit(dirty_refresh_intent(target.clone(), 7))
        .expect("submit delayed stale epoch");

    let snapshot = broker.inspect().expect("inspect quiet broker");
    assert_eq!(snapshot.target_count(), 1, "one target state must remain");
    assert!(
        snapshot.queue_depth() <= 1,
        "events are not queue entries: {}",
        snapshot.queue_depth()
    );
    assert_eq!(snapshot.running_count(), 0, "quiet events start no owner");
    assert_eq!(snapshot.targets().len(), 1);
    let pending = snapshot.target(&target).expect("coalesced target snapshot");
    assert_eq!(pending.target(), &target);
    assert_eq!(pending.desired_epoch(), 1_000);
    assert_eq!(pending.desired_snapshot(), "snapshot-1000");
    assert_eq!(pending.priority(), JobPriority::Background);
    assert_eq!(pending.state(), RefreshTargetState::Quiet);
    assert_eq!(
        pending.quiet_deadline_millis(),
        Some(last_event_at + 30_000),
        "quiet deadline is measured from the latest epoch and is not reset by a delayed old event"
    );

    clock.advance(REFRESH_QUIET_PERIOD - stale_delay - tick);
    assert!(
        broker
            .claim_next()
            .expect("claim before deadline")
            .is_none(),
        "the one thousand events must start no work before the quiet deadline"
    );
    clock.advance(tick);
    let claim = broker
        .claim_next()
        .expect("claim at deadline")
        .expect("latest coalesced intent becomes claimable at its deadline");
    assert_eq!(
        claim.intent().protocol_version,
        REFRESH_INTENT_PROTOCOL_VERSION
    );
    assert_eq!(claim.intent().target, target);
    assert_eq!(claim.intent().desired_epoch, 1_000);
    assert_eq!(claim.intent().desired_snapshot, "snapshot-1000");
    assert_eq!(claim.intent().reason, RefreshReason::DirtyEvent);
    assert_eq!(
        claim.intent().resource_class,
        RefreshResourceClass::Embedding
    );
    claim.complete().expect("complete coalesced refresh");
}

#[test]
fn refresh_broker_resets_quiet_deadline_from_the_last_dirty_event() {
    let arena = TestArena::new();
    let (broker, clock) = open_refresh_broker(&arena);
    let target = base_refresh_target("repo-a");

    broker
        .submit(dirty_refresh_intent(target.clone(), 1))
        .expect("submit initial dirty intent");
    clock.advance(Duration::from_secs(29));
    broker
        .submit(dirty_refresh_intent(target.clone(), 2))
        .expect("submit resetting dirty intent");
    let reset_at = clock.now_millis();

    let snapshot = broker.inspect().expect("inspect reset deadline");
    let pending = snapshot.target(&target).expect("base target snapshot");
    assert_eq!(pending.desired_epoch(), 2);
    assert_eq!(pending.desired_snapshot(), "snapshot-2");
    assert_eq!(
        pending.quiet_deadline_millis(),
        Some(reset_at + 30_000),
        "every later dirty event resets the full quiet period"
    );

    clock.advance(Duration::from_secs(1));
    assert!(
        broker
            .claim_next()
            .expect("claim at old deadline")
            .is_none(),
        "the first event's deadline must no longer admit work"
    );
    clock.advance(Duration::from_secs(29));
    // Keep the manual deadline fixed while observing nonblocking admission.
    let mut claim = None;
    poll_until(Duration::from_secs(10), || {
        claim = broker.claim_next().expect("claim at reset deadline");
        claim.is_some()
    });
    let claim = claim.expect("target becomes ready thirty seconds after the last event");
    assert_eq!(claim.intent().target, target);
    assert_eq!(claim.intent().desired_epoch, 2);
    assert_eq!(claim.intent().desired_snapshot, "snapshot-2");
    claim.complete().expect("complete reset refresh");
}

#[test]
fn refresh_broker_running_storm_keeps_one_latest_follow_up_and_no_second_owner() {
    let arena = TestArena::new();
    let (broker, clock) = open_refresh_broker(&arena);
    let target = overlay_refresh_target("repo-a", "wt-1");

    broker
        .submit(dirty_refresh_intent(target.clone(), 1))
        .expect("submit first refresh");
    clock.advance(REFRESH_QUIET_PERIOD);
    let first = broker
        .claim_next()
        .expect("claim first refresh")
        .expect("first refresh ready");

    for epoch in 2..=1_001 {
        broker
            .submit(dirty_refresh_intent(target.clone(), epoch))
            .expect("submit dirty intent during run");
    }

    let snapshot = broker.inspect().expect("inspect running storm");
    assert_eq!(snapshot.target_count(), 1);
    assert_eq!(snapshot.running_count(), 1);
    let running = snapshot.target(&target).expect("running target snapshot");
    assert_eq!(running.state(), RefreshTargetState::DirtyDuringRun);
    assert_eq!(running.follow_up_count(), 1, "follow-up state is bounded");
    assert_eq!(running.desired_epoch(), 1_001);
    assert_eq!(running.desired_snapshot(), "snapshot-1001");
    assert!(
        broker
            .claim_next()
            .expect("same-target claim while running")
            .is_none(),
        "a running target must never gain a concurrent second owner"
    );

    first.complete().expect("complete first refresh");
    let after_complete = broker.inspect().expect("inspect queued follow-up");
    let follow_up = after_complete
        .target(&target)
        .expect("follow-up target snapshot");
    assert_eq!(follow_up.state(), RefreshTargetState::Quiet);
    assert_eq!(follow_up.follow_up_count(), 1);

    clock.advance(REFRESH_QUIET_PERIOD);
    let second = broker
        .claim_next()
        .expect("claim coalesced follow-up")
        .expect("one follow-up becomes ready");
    assert_eq!(second.intent().desired_epoch, 1_001);
    assert_eq!(second.intent().desired_snapshot, "snapshot-1001");
    second.complete().expect("complete follow-up refresh");
    assert!(
        broker
            .claim_next()
            .expect("claim after follow-up")
            .is_none(),
        "the storm must not leave event-sized follow-up jobs"
    );
    let ready = broker.inspect().expect("inspect completed follow-up");
    let ready = ready.target(&target).expect("completed target snapshot");
    assert_eq!(ready.state(), RefreshTargetState::Ready);
    assert_eq!(ready.follow_up_count(), 0);
}

#[test]
fn refresh_broker_queue_depth_is_bounded_by_distinct_normalized_targets() {
    let arena = TestArena::new();
    let (broker, _clock) = open_refresh_broker(&arena);
    const DISTINCT_TARGETS: usize = 40;
    const EVENTS_PER_TARGET: usize = 25;

    for event in 0..EVENTS_PER_TARGET {
        for target_index in 0..DISTINCT_TARGETS {
            let scopes = if event % 2 == 0 {
                [RefreshScope::Files, RefreshScope::FilesDocs]
            } else {
                [RefreshScope::FilesDocs, RefreshScope::Files]
            };
            let target = RefreshTarget::overlay("repo-bound", format!("wt-{target_index}"), scopes);
            let epoch = u64::try_from(event * DISTINCT_TARGETS + target_index + 1)
                .expect("test epoch fits u64");
            broker
                .submit(dirty_refresh_intent(target, epoch))
                .expect("submit bounded queue intent");
        }
    }
    for target_index in 0..DISTINCT_TARGETS {
        let target = RefreshTarget::overlay(
            "repo-bound",
            format!("wt-{target_index}"),
            [RefreshScope::FilesDocs, RefreshScope::Files],
        );
        broker
            .submit(refresh_intent(
                target,
                2_000 + u64::try_from(target_index).expect("target index fits u64"),
                format!("manual-{target_index}"),
                JobPriority::ManualRebuild,
                RefreshReason::Manual,
            ))
            .expect("promote distinct target into the runnable queue");
    }

    let snapshot = broker.inspect().expect("inspect bounded queue");
    assert_eq!(
        snapshot.target_count(),
        DISTINCT_TARGETS,
        "scope-set order must normalize to the same logical target"
    );
    assert_eq!(
        snapshot.queue_depth(),
        DISTINCT_TARGETS,
        "promoted targets occupy exactly one queue entry per distinct normalized target"
    );
    assert_eq!(snapshot.targets().len(), DISTINCT_TARGETS);
    assert_eq!(snapshot.running_count(), 0);
}

#[test]
fn refresh_broker_status_excludes_killed_owner_and_preserves_latest_request() {
    let arena = TestArena::new();
    let root = arena.path("refresh-crash");
    let broker = RefreshBroker::open(&root, Duration::ZERO).expect("open broker");
    let target = base_refresh_target("repo-crash");
    broker
        .submit(dirty_refresh_intent(target.clone(), 1))
        .unwrap();
    let ready = arena.path("ready");
    let start = arena.path("start");
    let attempted = arena.path("attempted");
    let complete = arena.path("complete");
    let result = arena.path("result");
    let mut owner = spawn_helper(
        "refresh-crash-owner",
        &[
            ("GWT_COORD_ROLE", "claim-refresh-broker".to_string()),
            ("GWT_COORD_ROOT", root.to_string_lossy().into_owned()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
            ("GWT_COORD_SIGNAL", start.to_string_lossy().into_owned()),
            (
                "GWT_COORD_MARKER2",
                attempted.to_string_lossy().into_owned(),
            ),
            ("GWT_COORD_SIGNAL2", complete.to_string_lossy().into_owned()),
            ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(20));
    fs::write(&start, b"claim").unwrap();
    wait_for_file(&attempted, Duration::from_secs(20));
    assert_eq!(
        read_when_published(&result, Duration::from_secs(20)),
        "claimed"
    );
    let record_path = fs::read_dir(root.join("targets"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .expect("target record");
    // Windows owner locks prevent reading their locked bytes; compare the
    // durable JSON while the child still owns its claim.
    let live_bytes = fs::read(&record_path).unwrap();
    assert_eq!(broker.scan().unwrap().running_count(), 1);
    assert_eq!(
        fs::read(&record_path).unwrap(),
        live_bytes,
        "scan preserves a live owner"
    );
    broker
        .submit(dirty_refresh_intent(target.clone(), 2))
        .unwrap();
    assert_eq!(broker.inspect().unwrap().running_count(), 1);
    owner.child.kill().expect("kill refresh owner");
    owner.child.wait().expect("reap refresh owner");
    let before = recursive_file_bytes(&root);
    let snapshot = broker.inspect().expect("status after owner exit");
    assert_eq!(snapshot.running_count(), 0, "dead owners are not running");
    assert_eq!(
        recursive_file_bytes(&root),
        before,
        "inspect remains read-only"
    );
    let recovered = broker.scan().expect("recover abandoned owner");
    let recovered_target = recovered.target(&target).unwrap();
    assert_eq!(recovered_target.state(), RefreshTargetState::Queued);
    assert_eq!(recovered_target.running_epoch(), None);
    assert_eq!(recovered_target.follow_up_count(), 0);
    assert_eq!(
        broker.inspect().unwrap(),
        recovered,
        "scan persists recovery"
    );
    // Parallel helper forks can briefly retain the host flock until exec.
    // Reaping this owner does not make every inherited descriptor disappear.
    let mut claim = None;
    poll_until(Duration::from_secs(10), || {
        claim = broker.claim_next().expect("claim recovered request");
        claim.is_some()
    });
    let claim = claim.expect("recover latest request");
    assert_eq!(claim.intent().desired_epoch, 2);
    assert_eq!(claim.intent().desired_snapshot, "snapshot-2");
    claim.complete().unwrap();
}

#[test]
fn refresh_broker_two_processes_cannot_claim_the_same_target_concurrently() {
    let arena = TestArena::new();
    let broker_root = arena.path("refresh-broker-concurrent");
    let broker = RefreshBroker::open(&broker_root, Duration::ZERO)
        .expect("open refresh broker for concurrent processes");
    let target = overlay_refresh_target("repo-concurrent", "wt-1");
    broker
        .submit(dirty_refresh_intent(target, 1))
        .expect("submit concurrent claim target");

    let start_signal = arena.path("refresh-claim-start-signal");
    let complete_signal = arena.path("refresh-claim-complete-signal");
    let mut helpers = Vec::new();
    let mut results = Vec::new();
    for index in 0..2 {
        let ready = arena.path(&format!("refresh-claim-ready-{index}"));
        let attempted = arena.path(&format!("refresh-claim-attempted-{index}"));
        let result = arena.path(&format!("refresh-claim-result-{index}"));
        helpers.push(spawn_helper(
            &format!("refresh-claimant-{index}"),
            &[
                ("GWT_COORD_ROLE", "claim-refresh-broker".to_string()),
                ("GWT_COORD_ROOT", broker_root.to_string_lossy().into_owned()),
                ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
                (
                    "GWT_COORD_SIGNAL",
                    start_signal.to_string_lossy().into_owned(),
                ),
                (
                    "GWT_COORD_MARKER2",
                    attempted.to_string_lossy().into_owned(),
                ),
                (
                    "GWT_COORD_SIGNAL2",
                    complete_signal.to_string_lossy().into_owned(),
                ),
                ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
            ],
        ));
        results.push((ready, attempted, result));
    }
    for (ready, _, _) in &results {
        wait_for_file(ready, Duration::from_secs(20));
    }
    fs::write(&start_signal, b"claim").expect("release refresh claimants");
    for (_, attempted, _) in &results {
        wait_for_file(attempted, Duration::from_secs(20));
    }

    let claimed = results
        .iter()
        .filter(|(_, _, result)| read_when_published(result, Duration::from_secs(20)) == "claimed")
        .count();
    assert_eq!(
        claimed, 1,
        "two OS processes must expose exactly one same-target owner while both claims are live"
    );
    fs::write(&complete_signal, b"complete").expect("release refresh claim owner");
    for helper in helpers {
        wait_success(helper, Duration::from_secs(20));
    }
}

#[test]
fn refresh_broker_two_processes_cannot_claim_different_repositories_concurrently() {
    let arena = TestArena::new();
    let root = arena.path("refresh-host-cap");
    let broker = RefreshBroker::open(&root, Duration::ZERO).expect("open broker");
    broker
        .submit(dirty_refresh_intent(base_refresh_target("repo-a"), 1))
        .expect("submit first repo");
    let first = broker.claim_next().expect("claim").expect("first repo");
    broker
        .submit(dirty_refresh_intent(base_refresh_target("repo-b"), 1))
        .expect("submit second repo");
    let ready = arena.path("refresh-ready");
    let start = arena.path("refresh-start");
    let attempted = arena.path("refresh-attempted");
    let complete = arena.path("refresh-complete");
    let result = arena.path("refresh-result");
    let helper = spawn_helper(
        "foreign-refresh-claim",
        &[
            ("GWT_COORD_ROLE", "claim-refresh-broker".to_string()),
            ("GWT_COORD_ROOT", root.to_string_lossy().into_owned()),
            ("GWT_COORD_MARKER", ready.to_string_lossy().into_owned()),
            ("GWT_COORD_SIGNAL", start.to_string_lossy().into_owned()),
            (
                "GWT_COORD_MARKER2",
                attempted.to_string_lossy().into_owned(),
            ),
            ("GWT_COORD_SIGNAL2", complete.to_string_lossy().into_owned()),
            ("GWT_COORD_RESULT", result.to_string_lossy().into_owned()),
        ],
    );
    wait_for_file(&ready, Duration::from_secs(20));
    fs::write(&start, b"claim").expect("start helper");
    wait_for_file(&attempted, Duration::from_secs(20));
    let outcome = read_when_published(&result, Duration::from_secs(20));
    fs::write(&complete, b"complete").expect("release helper");
    wait_success(helper, Duration::from_secs(20));
    first.complete().expect("complete first repo");
    assert_eq!(outcome, "idle", "refresh claim cap applies across repos");
}

#[test]
fn refresh_broker_background_claim_rest_matches_elapsed_time_across_repositories() {
    let arena = TestArena::new();
    let clock = Arc::new(ManualRefreshBrokerClock::new(10_000));
    let root = arena.path("refresh-duty-budget");
    let broker =
        RefreshBroker::open_with_clock(&root, Duration::ZERO, clock.clone()).expect("open broker");
    for repo in ["repo-a", "repo-b"] {
        broker
            .submit(dirty_refresh_intent(base_refresh_target(repo), 1))
            .expect("submit repo");
    }
    let first = broker.claim_next().expect("claim").expect("first repo");
    let first_target = first.intent().target.clone();
    let submitted_targets = [base_refresh_target("repo-a"), base_refresh_target("repo-b")];
    assert!(submitted_targets.contains(&first_target));
    assert_eq!(first.intent().desired_epoch, 1);
    assert_eq!(first.intent().desired_snapshot, "snapshot-1");
    clock.advance(Duration::from_secs(46));
    first.complete().expect("complete first repo");
    let reopened =
        RefreshBroker::open_with_clock(root, Duration::ZERO, clock.clone()).expect("reopen broker");
    assert!(reopened.claim_next().expect("immediate claim").is_none());
    clock.advance(Duration::from_secs(45));
    assert!(reopened.claim_next().expect("claim before rest").is_none());
    clock.advance(Duration::from_secs(1));
    // Keep the manual rest boundary fixed while observing nonblocking admission.
    let mut claim = None;
    poll_until(Duration::from_secs(10), || {
        claim = reopened.claim_next().expect("claim after rest");
        claim.is_some()
    });
    let second = claim.expect("second repo");
    assert!(submitted_targets.contains(&second.intent().target));
    assert_ne!(second.intent().target, first_target);
    assert_eq!(second.intent().desired_epoch, 1);
    assert_eq!(second.intent().desired_snapshot, "snapshot-1");
}

#[test]
fn refresh_broker_manual_and_interactive_claims_bypass_background_rest() {
    let arena = TestArena::new();
    let clock = Arc::new(ManualRefreshBrokerClock::new(10_000));
    let broker =
        RefreshBroker::open_with_clock(arena.path("refresh-urgent"), Duration::ZERO, clock.clone())
            .expect("open broker");
    let target = base_refresh_target("repo-a");
    broker
        .submit(dirty_refresh_intent(target.clone(), 1))
        .expect("submit");
    let first = broker.claim_next().expect("claim").expect("background");
    clock.advance(Duration::from_secs(60));
    first.complete().expect("complete background");
    for priority in [JobPriority::ManualRebuild, JobPriority::InteractiveSearch] {
        broker
            .submit(refresh_intent(
                target.clone(),
                1,
                "snapshot-1",
                priority,
                RefreshReason::Manual,
            ))
            .expect("promote");
        broker
            .claim_next()
            .expect("claim urgent")
            .expect("urgent bypasses rest")
            .complete()
            .expect("complete urgent");
    }
}

#[test]
fn refresh_broker_sustained_background_work_occupies_half_the_observation_window() {
    let arena = TestArena::new();
    let clock = Arc::new(ManualRefreshBrokerClock::new(10_000));
    let broker = RefreshBroker::open_with_clock(
        arena.path("refresh-duty-measurement"),
        Duration::ZERO,
        clock.clone(),
    )
    .expect("open broker");
    let observation_started = clock.now_millis();
    let mut active_millis = 0;
    for epoch in 1..=10 {
        let target = base_refresh_target(if epoch % 2 == 0 { "repo-a" } else { "repo-b" });
        broker
            .submit(dirty_refresh_intent(target, epoch))
            .expect("submit required work");
        // Parallel helper forks can briefly retain a flock descriptor until
        // exec. Observe admission without advancing the broker's manual clock.
        let mut claim = None;
        poll_until(Duration::from_secs(10), || {
            claim = broker.claim_next().expect("claim");
            claim.is_some()
        });
        let claim = claim.expect("work admitted after rest");
        clock.advance(Duration::from_secs(30));
        active_millis += 30_000;
        claim.complete().expect("complete quantum");
        // Leave another repository runnable throughout the rest, so this is
        // admission throttling rather than an empty queue's incidental idle.
        broker
            .submit(dirty_refresh_intent(
                base_refresh_target("repo-pending"),
                epoch,
            ))
            .expect("submit during rest");
        assert!(broker.claim_next().expect("probe during rest").is_none());
        clock.advance(Duration::from_secs(30));
    }
    let observation_millis = clock.now_millis() - observation_started;
    assert_eq!(observation_millis, 600_000);
    assert_eq!(active_millis, 300_000);
    println!(
        "refresh occupation: {active_millis}/{observation_millis} ms = 50%; max claim = 30000 ms"
    );
}

#[test]
fn refresh_broker_promotes_priority_while_inspect_remains_read_only() {
    let arena = TestArena::new();
    let (broker, _clock) = open_refresh_broker(&arena);
    let broker_root = arena.path("refresh-broker");
    let promoted_target = base_refresh_target("repo-priority-a");
    let quiet_target = base_refresh_target("repo-priority-b");

    broker
        .submit(dirty_refresh_intent(promoted_target.clone(), 1))
        .expect("submit promotable background intent");
    broker
        .submit(dirty_refresh_intent(quiet_target.clone(), 1))
        .expect("submit second background intent");
    broker
        .submit(refresh_intent(
            promoted_target.clone(),
            1,
            "snapshot-1",
            JobPriority::InteractiveSearch,
            RefreshReason::Search,
        ))
        .expect("promote target through interactive intent");
    broker
        .submit(dirty_refresh_intent(promoted_target.clone(), 2))
        .expect("submit newer background epoch after promotion");

    let bytes_before_inspect = recursive_file_bytes(&broker_root);
    for _ in 0..3 {
        let snapshot = broker.inspect().expect("read broker status");
        assert_eq!(snapshot.target_count(), 2);
        assert!(
            snapshot.queue_depth() <= snapshot.target_count(),
            "queue depth must remain bounded by distinct targets"
        );
        assert_eq!(snapshot.running_count(), 0);
        let promoted = snapshot
            .target(&promoted_target)
            .expect("promoted target snapshot");
        assert_eq!(promoted.target(), &promoted_target);
        assert_eq!(promoted.priority(), JobPriority::InteractiveSearch);
        assert_eq!(promoted.state(), RefreshTargetState::Queued);
        assert_eq!(promoted.desired_epoch(), 2);
        assert_eq!(promoted.desired_snapshot(), "snapshot-2");
        assert_eq!(promoted.follow_up_count(), 0);
        assert_eq!(
            snapshot
                .target(&quiet_target)
                .expect("quiet target snapshot")
                .state(),
            RefreshTargetState::Quiet
        );
    }
    assert_eq!(
        recursive_file_bytes(&broker_root),
        bytes_before_inspect,
        "inspect must not change, append, or create durable broker bytes"
    );

    let claim = broker
        .claim_next()
        .expect("claim after read-only inspections")
        .expect("inspection must not consume promoted work");
    assert_eq!(claim.intent().target, promoted_target);
    assert_eq!(claim.intent().priority, JobPriority::InteractiveSearch);
    assert_eq!(claim.intent().desired_epoch, 2);
    assert_eq!(claim.intent().desired_snapshot, "snapshot-2");
    claim.complete().expect("complete promoted refresh");

    assert!(
        broker
            .claim_next()
            .expect("claim quiet background target")
            .is_none(),
        "inspect and promotion must not bypass another target's quiet period"
    );
}

// ---------------------------------------------------------------------------
// Issue #4086 AC-5: the #4071 chronology — index-issues, then files-docs, then
// index-issues again claim the heavy lease back to back — must admit a
// verification claimant that was refused once before the second index job.
// ---------------------------------------------------------------------------

#[test]
fn refused_verification_is_admitted_before_the_next_background_index_job() {
    use gwt_core::index_coordinator::{CoordinatorError, VERIFICATION_RESERVATION_TTL};

    let arena = TestArena::new();
    let coordinator = IndexCoordinator::open(&arena.coord_root).expect("open coordinator");
    let non_blocking = Duration::from_millis(250);
    let index_wait = Duration::from_millis(400);

    let own = |key: &TargetKey, priority: JobPriority| match coordinator
        .request_job(key, priority, Duration::from_secs(5))
        .expect("request job")
    {
        JobAdmission::Owner(guard) => guard,
        JobAdmission::Joined(_) => panic!("{} must be free", key.file_stem()),
    };

    // 02:26Z — index-issues (background, full) takes the heavy lease.
    let issues_key = TargetKey::repo_shared("99a8660247f5bc49", "issues");
    let index_issues = own(&issues_key, JobPriority::Background);
    let issues_lease = index_issues
        .acquire_heavy(Duration::from_secs(5))
        .expect("first index job owns an idle host");

    // The agent's `verify.lease.acquire` is refused (non-blocking) and leaves
    // its intent behind as a reservation instead of vanishing.
    let verify_key = TargetKey::verification("99a8660247f5bc49", "0bdb8556929a0889");
    let verify = own(&verify_key, JobPriority::ManualRebuild);
    match verify.acquire_heavy_with_ttl(non_blocking, Duration::from_secs(600)) {
        Err(CoordinatorError::Timeout { .. }) => {}
        Ok(_) => panic!("verification must be refused while the index runs"),
        Err(err) => panic!("unexpected coordinator error: {err}"),
    }
    coordinator
        .reserve_heavy(
            &verify_key,
            JobPriority::ManualRebuild,
            VERIFICATION_RESERVATION_TTL,
            Some("Issue 4071 verify"),
        )
        .expect("reserve");

    // 02:50Z — index-issues completes and the host immediately queues
    // files-docs. Before this fix it won the lease here.
    drop(issues_lease);
    index_issues.complete(JobOutcome::Completed).unwrap();
    let docs_key = TargetKey::worktree("99a8660247f5bc49", "files-docs", "0bdb8556929a0889");
    let files_docs = own(&docs_key, JobPriority::Background);
    match files_docs.acquire_heavy(index_wait) {
        Err(CoordinatorError::Timeout { .. }) => {}
        Ok(_) => panic!("files-docs must defer to the reserved verification"),
        Err(err) => panic!("unexpected coordinator error: {err}"),
    }

    // The agent's next retry (3 minutes later in production) is admitted.
    let verify_lease = verify
        .acquire_heavy_with_ttl(non_blocking, Duration::from_secs(600))
        .expect("verification wins the freed lease");
    let status = coordinator.heavy_lease_status().unwrap();
    assert_eq!(
        status.pending, 0,
        "the granted verification consumes its own reservation"
    );
    assert_eq!(
        status.target.as_deref(),
        Some(verify_key.file_stem().as_str())
    );

    // Only once verification is done do the queued index jobs run, in order.
    match files_docs.acquire_heavy(index_wait) {
        Err(CoordinatorError::Timeout { .. }) => {}
        Ok(_) => panic!("index jobs stay excluded while verification holds"),
        Err(err) => panic!("unexpected coordinator error: {err}"),
    }
    drop(verify_lease);
    verify.complete(JobOutcome::Completed).unwrap();

    let docs_lease = files_docs
        .acquire_heavy(Duration::from_secs(5))
        .expect("files-docs resumes after verification");
    drop(docs_lease);
    files_docs.complete(JobOutcome::Completed).unwrap();

    // 03:03Z — the second index-issues (full) is now unobstructed.
    let index_issues = own(&issues_key, JobPriority::Background);
    let issues_lease = index_issues
        .acquire_heavy(Duration::from_secs(5))
        .expect("second index job runs once nothing is reserved");
    drop(issues_lease);
    index_issues.complete(JobOutcome::Completed).unwrap();
}
