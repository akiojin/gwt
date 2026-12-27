use std::{
    fs::{self, FileTimes},
    path::Path,
    time::{Duration, SystemTime},
};

use gwt_agent::{
    runtime_gc::{
        collect_stale_runtime_namespaces, collect_stale_runtime_namespaces_in_turn,
        RUNTIME_NAMESPACE_GC_INTERVAL, RUNTIME_NAMESPACE_MIN_AGE,
    },
    AgentId, AgentStatus, Session, SessionRuntimeState,
};

const AGE: Duration = RUNTIME_NAMESPACE_MIN_AGE;

#[test]
fn runtime_gc_reclaims_five_minute_dead_namespaces_on_minute_schedule() {
    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let old = now - Duration::from_secs(5 * 60);
    namespace(root.path(), 1, "dead", old);
    namespace(root.path(), 2, "recent", old + Duration::from_secs(1));

    let report = collect_stale_runtime_namespaces(root.path(), now, AGE, |_| Some(false)).unwrap();
    assert_eq!(report.reclaimed, 1);
    assert_eq!(report.retained, 1);
    assert_eq!(report.reasons["recent"], 1);
    assert!(!gwt_agent::runtime_state_dir_for_pid(root.path(), 1).exists());
    assert!(gwt_agent::runtime_state_dir_for_pid(root.path(), 2).exists());
    assert!(RUNTIME_NAMESPACE_GC_INTERVAL <= Duration::from_secs(60));
}

/// Each gwt process of a computer asks for the look once a minute, and one of
/// them does it. A clock that was set back does not hold it up.
#[test]
fn runtime_gc_looks_once_for_all_processes_of_an_interval() {
    let root = tempfile::tempdir().unwrap();
    let interval = Duration::from_secs(50);
    let look = |now| {
        collect_stale_runtime_namespaces_in_turn(root.path(), now, AGE, interval, |_| Some(false))
            .unwrap()
            .map(|report| report.reclaimed)
    };
    let now = SystemTime::now();
    namespace(root.path(), 1, "one", now - AGE);
    assert_eq!(look(now), Some(1));
    namespace(root.path(), 2, "two", now - AGE);
    let done = fs::metadata(root.path().join(".runtime-gc.done")).unwrap();
    let done = done.modified().unwrap();
    assert_eq!(look(done + interval / 2), None);
    // Another process finished after this one read its clock.
    assert_eq!(look(done - Duration::from_secs(1)), None);
    assert_eq!(look(done - Duration::from_secs(3600)), Some(0));
    set_mtime(root.path().join(".runtime-gc.done"), done);
    assert_eq!(look(done + interval), Some(1));
}

/// Every hook-driven Session leaves a bridge receipt and its lock beside the
/// sidecar. They describe that sidecar's launch and go when it goes.
#[test]
fn runtime_gc_reclaims_the_bridge_companions_of_a_dead_sidecar() {
    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let old = now - AGE;
    let companions = |pid: u32, id: &str, modified: SystemTime| {
        let dir = gwt_agent::runtime_state_dir_for_pid(root.path(), pid);
        fs::create_dir_all(&dir).unwrap();
        for extension in ["bridge-receipt", "bridge-lock"] {
            let path = dir.join(format!("{id}.{extension}"));
            fs::write(&path, b"{}").unwrap();
            set_mtime(&path, modified);
        }
        set_mtime(&dir, modified.min(old));
    };
    namespace(root.path(), 1, "dead", old);
    companions(1, "dead", old);
    // A sidecar removed by an earlier pass leaves its companions behind.
    companions(2, "orphan", old);
    namespace(root.path(), 3, "written", old);
    companions(3, "written", old + Duration::from_secs(1));
    namespace(root.path(), 4, "stray", old);
    let stray = gwt_agent::runtime_state_dir_for_pid(root.path(), 4).join("stray.bridge-notes");
    fs::write(&stray, b"{}").unwrap();
    set_mtime(&stray, old);
    set_mtime(gwt_agent::runtime_state_dir_for_pid(root.path(), 4), old);

    let report = collect_stale_runtime_namespaces(root.path(), now, AGE, |_| Some(false)).unwrap();
    assert_eq!(report.reclaimed, 2, "{:?}", report.reasons);
    for pid in [1, 2] {
        assert!(!gwt_agent::runtime_state_dir_for_pid(root.path(), pid).exists());
    }
    assert_eq!(report.reasons["recent"], 1);
    assert_eq!(report.reasons["unknown_file"], 1);
    for (pid, id) in [(3, "written"), (4, "stray")] {
        assert!(gwt_agent::runtime_state_path_for_pid(root.path(), pid, id).exists());
    }
}

#[test]
fn runtime_gc_keeps_namespace_during_sidecar_publication() {
    use fs2::FileExt;
    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    namespace(
        root.path(),
        1,
        "publishing",
        now - AGE - Duration::from_secs(60),
    );
    let publication = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.path().join(".runtime-publication.lock"))
        .unwrap();
    FileExt::lock_shared(&publication).unwrap();
    let report = collect_stale_runtime_namespaces(root.path(), now, AGE, |_| Some(false)).unwrap();
    assert_eq!(report.reclaimed, 0);
    assert_eq!(report.reasons["publication_busy"], 1);
    let path = gwt_agent::runtime_state_path_for_pid(root.path(), 1, "publishing");
    SessionRuntimeState::new(AgentStatus::Running)
        .save(&path)
        .unwrap();
    FileExt::unlock(&publication).unwrap();
    let report =
        collect_stale_runtime_namespaces(root.path(), SystemTime::now(), AGE, |_| Some(false))
            .unwrap();
    assert_eq!(report.reclaimed, 0);
    assert_eq!(report.reasons["recent"], 1);
    assert_eq!(
        SessionRuntimeState::load(&path).unwrap().status,
        AgentStatus::Running
    );
}

fn namespace(root: &Path, pid: u32, id: &str, modified: SystemTime) {
    let dir = gwt_agent::runtime_state_dir_for_pid(root, pid);
    let path = dir.join(format!("{id}.json"));
    let mut runtime = SessionRuntimeState::new(AgentStatus::Stopped);
    runtime.updated_at = modified.into();
    runtime.last_activity_at = modified.into();
    fs::create_dir_all(&dir).unwrap();
    fs::write(&path, serde_json::to_vec(&runtime).unwrap()).unwrap();
    for path in [&path, &dir] {
        set_mtime(path, modified);
    }
}

#[test]
fn runtime_gc_retains_live_unknown_recent_and_restore_namespaces() {
    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let old = now - AGE - Duration::from_secs(60);
    for (pid, id) in [
        (1, "dead"),
        (2, "live"),
        (3, "unknown"),
        (4, "recent"),
        (5, "restore"),
        (6, "active"),
        (7, "terminal"),
        (8, "interrupted"),
    ] {
        namespace(root.path(), pid, id, if pid == 4 { now } else { old });
    }
    let mut restore = Session::new(root.path(), "main", AgentId::Codex);
    restore.id = "restore".into();
    restore.status = AgentStatus::Stopped;
    restore.restore_window_on_startup = true;
    restore.agent_session_id = Some("conversation".into());
    restore.save(root.path()).unwrap();
    let original = fs::read(root.path().join("restore.toml")).unwrap();
    let mut active = restore.clone();
    active.id = "active".into();
    active.status = AgentStatus::Running;
    active.restore_window_on_startup = false;
    active.save(root.path()).unwrap();
    let mut terminal = active.clone();
    terminal.id = "terminal".into();
    terminal.status = AgentStatus::Stopped;
    terminal.save(root.path()).unwrap();
    let mut interrupted = terminal.clone();
    interrupted.id = "interrupted".into();
    interrupted.status = AgentStatus::Interrupted;
    interrupted.worktree_path = root.path().join("missing-worktree");
    interrupted.save(root.path()).unwrap();

    let report = collect_stale_runtime_namespaces(root.path(), now, AGE, |pid| match pid {
        2 => Some(true),
        3 => None,
        _ => Some(false),
    })
    .unwrap();
    assert_eq!(report.reclaimed, 2);
    assert_eq!(report.retained, 6);
    assert_eq!(report.reasons["live_pid"], 1);
    assert_eq!(report.reasons["unknown_pid"], 1);
    assert_eq!(report.reasons["recent"], 1);
    assert_eq!(report.reasons["session_recovery"], 3);
    assert_eq!(
        fs::read(root.path().join("restore.toml")).unwrap(),
        original
    );
    assert_eq!(
        Session::load(&root.path().join("restore.toml"))
            .unwrap()
            .agent_session_id
            .as_deref(),
        Some("conversation")
    );
    for pid in [2, 3, 4, 5, 6, 8] {
        assert!(gwt_agent::runtime_state_dir_for_pid(root.path(), pid).exists());
    }
    assert!(!gwt_agent::runtime_state_dir_for_pid(root.path(), 7).exists());
    assert!(root.path().join("terminal.toml").exists());
}

/// Issue #8121: a dead Host's sidecar kept for recovery is read by every
/// Session census. It is kept for the retention, not for ever; the Session
/// record and its recovery receipt stay.
#[test]
fn runtime_gc_reclaims_recovery_namespaces_after_the_retention() {
    use gwt_agent::runtime_gc::RUNTIME_RECOVERY_RETENTION;

    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let expired = now - RUNTIME_RECOVERY_RETENTION;
    let kept = expired + Duration::from_secs(60);
    for (pid, id, modified) in [
        (1, "restore-expired", expired),
        (2, "restore-kept", kept),
        (3, "receipt-expired", expired),
        (4, "receipt-kept", kept),
    ] {
        namespace(root.path(), pid, id, modified);
    }
    for id in ["restore-expired", "restore-kept"] {
        let mut session = Session::new(root.path(), "main", AgentId::Codex);
        session.id = id.into();
        session.status = AgentStatus::Running;
        session.restore_window_on_startup = true;
        session.save(root.path()).unwrap();
    }
    fs::create_dir(root.path().join("execution-launch-recovery")).unwrap();
    for id in ["receipt-expired", "receipt-kept"] {
        let receipt = root
            .path()
            .join(format!("execution-launch-recovery/{id}.json"));
        fs::write(receipt, "{}").unwrap();
    }

    let report = collect_stale_runtime_namespaces(root.path(), now, AGE, |_| Some(false)).unwrap();
    assert_eq!(report.reclaimed, 2, "{:?}", report.reasons);
    assert_eq!(report.reasons["session_recovery"], 2);
    for pid in [1, 3] {
        assert!(!gwt_agent::runtime_state_dir_for_pid(root.path(), pid).exists());
    }
    for pid in [2, 4] {
        assert!(gwt_agent::runtime_state_dir_for_pid(root.path(), pid).exists());
    }
    assert!(root.path().join("restore-expired.toml").exists());
    assert!(root
        .path()
        .join("execution-launch-recovery/receipt-expired.json")
        .exists());
}

#[test]
fn runtime_gc_retains_uncertain_sidecars_and_pending_recovery() {
    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let old = now - AGE - Duration::from_secs(60);
    for (pid, id) in [
        (1, "corrupt"),
        (2, "child"),
        (3, "receipt"),
        (4, "unreadable"),
        (5, "fresh-file"),
    ] {
        namespace(root.path(), pid, id, old);
    }
    let corrupt = gwt_agent::runtime_state_path_for_pid(root.path(), 1, "corrupt");
    fs::write(&corrupt, "{").unwrap();
    set_mtime(&corrupt, old);
    let child = gwt_agent::runtime_state_path_for_pid(root.path(), 2, "child");
    let mut runtime = SessionRuntimeState::load(&child).unwrap();
    runtime.child_pid = Some(42);
    runtime.child_started_at = Some(1);
    runtime.save(&child).unwrap();
    set_mtime(&child, old);
    set_mtime(child.parent().unwrap(), old);
    fs::create_dir(root.path().join("execution-launch-recovery")).unwrap();
    fs::write(
        root.path().join("execution-launch-recovery/receipt.json"),
        "{}",
    )
    .unwrap();
    fs::write(root.path().join("unreadable.toml"), "invalid").unwrap();
    set_mtime(
        gwt_agent::runtime_state_path_for_pid(root.path(), 5, "fresh-file"),
        now,
    );
    let report = collect_stale_runtime_namespaces(root.path(), now, AGE, |pid| {
        if pid == 42 {
            None
        } else {
            Some(false)
        }
    })
    .unwrap();
    assert_eq!(report.reclaimed, 0);
    assert_eq!(report.retained, 5);
    assert_eq!(report.reasons["unreadable"], 1);
    assert_eq!(report.reasons["child_runtime"], 1);
    assert_eq!(report.reasons["session_recovery"], 1);
    assert_eq!(report.reasons["session_unavailable"], 1);
    assert_eq!(report.reasons["recent"], 1);
}

#[cfg(unix)]
#[test]
fn runtime_gc_never_follows_namespace_or_sidecar_links() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let old = now - AGE - Duration::from_secs(60);
    namespace(root.path(), 1, "linked", old);
    fs::write(outside.path().join("proof.json"), "keep").unwrap();
    symlink(outside.path(), root.path().join("runtime/2")).unwrap();
    let file = gwt_agent::runtime_state_path_for_pid(root.path(), 1, "linked");
    fs::remove_file(&file).unwrap();
    symlink(outside.path().join("proof.json"), file).unwrap();
    set_mtime(root.path().join("runtime/1"), old);
    let report = collect_stale_runtime_namespaces(root.path(), now, AGE, |_| Some(false)).unwrap();
    assert_eq!(report.reclaimed, 0);
    assert_eq!(report.retained, 2);
    assert_eq!(
        fs::read(outside.path().join("proof.json")).unwrap(),
        b"keep"
    );
}

#[cfg(windows)]
#[test]
fn runtime_gc_never_follows_namespace_junctions() {
    use gwt_core::process::{resolved_command, ProcessPlanRequest};

    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("runtime")).unwrap();
    fs::write(outside.path().join("proof.json"), "keep").unwrap();
    let junction = root.path().join("runtime").join("1");
    let status = resolved_command(
        ProcessPlanRequest::new("cmd.exe")
            .args(["/c", "mklink", "/J"])
            .arg(&junction)
            .arg(outside.path()),
    )
    .unwrap()
    .output()
    .unwrap();
    assert!(status.status.success(), "junction creation: {:?}", status);
    let report =
        collect_stale_runtime_namespaces(root.path(), SystemTime::now(), AGE, |_| Some(false))
            .unwrap();
    assert_eq!(report.reclaimed, 0);
    assert_eq!(report.reasons["unknown_path"], 1);
    assert_eq!(
        fs::read(outside.path().join("proof.json")).unwrap(),
        b"keep"
    );
}

#[test]
fn runtime_gc_6000_stale_namespaces_leave_only_live_census_targets() {
    let root = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let old = now - AGE - Duration::from_secs(60);
    for pid in 1..=6000 {
        namespace(root.path(), pid, "orphan", old);
    }
    for pid in 6001..=6008 {
        namespace(root.path(), pid, "live", old);
    }
    let report =
        collect_stale_runtime_namespaces(root.path(), now, AGE, |pid| Some(pid > 6000)).unwrap();
    assert_eq!(report.reclaimed, 6000);
    assert_eq!(report.retained, 8);
    let remaining: Vec<_> = fs::read_dir(root.path().join("runtime"))
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .parse::<u32>()
                .unwrap()
        })
        .collect();
    assert_eq!(remaining.len(), 8);
    assert!(remaining.iter().all(|pid| *pid > 6000));
}

fn set_mtime(path: impl AsRef<Path>, modified: SystemTime) {
    fs::set_times(path, FileTimes::new().set_modified(modified)).unwrap();
}
