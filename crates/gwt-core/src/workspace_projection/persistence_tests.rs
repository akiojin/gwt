use sha2::Digest;

use crate::paths::{gwt_repo_local_work_event_shard_path, gwt_repo_local_work_events_dir};

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SyncCall {
    File(PathBuf),
    /// A file sync that is only an ordering barrier on macOS; the caller's
    /// following full directory sync makes it durable.
    FileBeforeRename(PathBuf),
    Directory(PathBuf),
}

struct TestSyncState {
    skip: bool,
    calls: Vec<SyncCall>,
}

thread_local! {
    static TEST_SYNC_STATE: std::cell::RefCell<Option<TestSyncState>> = const {
        std::cell::RefCell::new(None)
    };
}

/// Only individual non-durability tests may opt in; shared fixtures stay real.
struct TestSyncPolicy {
    previous: Option<TestSyncState>,
    // A scope must be restored on the thread where it was installed.
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl TestSyncPolicy {
    fn new(skip: bool) -> Self {
        Self {
            previous: TEST_SYNC_STATE.with(|state| {
                state.replace(Some(TestSyncState {
                    skip,
                    calls: Vec::new(),
                }))
            }),
            _thread: std::marker::PhantomData,
        }
    }

    fn calls(&self) -> Vec<SyncCall> {
        TEST_SYNC_STATE.with(|state| state.borrow().as_ref().unwrap().calls.clone())
    }
}

impl Drop for TestSyncPolicy {
    fn drop(&mut self) {
        TEST_SYNC_STATE.with(|state| {
            state.replace(self.previous.take());
        });
    }
}

pub(super) fn skip_test_sync(call: SyncCall) -> bool {
    TEST_SYNC_STATE.with(|state| {
        let mut state = state.borrow_mut();
        let Some(state) = state.as_mut() else {
            return false;
        };
        state.calls.push(call);
        state.skip
    })
}

#[test]
fn atomic_write_removes_scratch_after_failed_rename() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("works.json");
    fs::create_dir(&path).unwrap();
    assert!(write_atomic(&path, b"replacement").is_err());
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn startup_prunes_only_abandoned_project_state_writes() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("0123456789abcdef/project-state");
    fs::create_dir_all(&state).unwrap();
    let id = Uuid::new_v4();
    let abandoned = [
        format!(".works.json.tmp-42-{id}"),
        format!(".pending-state-transaction.json.tmp-42-{id}"),
    ];
    let retained = [
        format!(".works.json.tmp-43-{id}"),
        format!(".works.json.tmp-44-{id}"),
        format!(".pm.json.tmp-42-{id}"),
        ".works.json.tmp-42-invalid".into(),
        "pending-state-transaction.json".into(),
        "works.json".into(),
        ".works.json.lock".into(),
    ];
    for name in abandoned.iter().chain(&retained) {
        fs::write(state.join(name), b"data").unwrap();
    }
    prune_interrupted_project_writes(temp.path(), |pid| match pid {
        42 => Some(false),
        43 => Some(true),
        _ => None,
    });
    assert!(abandoned.iter().all(|name| !state.join(name).exists()));
    assert!(retained.iter().all(|name| state.join(name).is_file()));
}

#[test]
fn atomic_write_records_file_then_directory_sync_requests() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("current.json");
    let policy = TestSyncPolicy::new(false);
    write_atomic(&path, b"replacement").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    assert_eq!(
        policy.calls(),
        vec![
            SyncCall::FileBeforeRename(path),
            SyncCall::Directory(temp.path().to_path_buf()),
        ]
    );
}

#[test]
fn file_sync_before_rename_succeeds_on_a_real_file() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("barrier.json");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(b"ordered").unwrap();
    sync_file_before_rename(&file, &path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"ordered");
}

#[test]
fn test_sync_policy_is_thread_local_and_restores_after_nested_panic() {
    let call = SyncCall::Directory(PathBuf::from("scope-check"));
    assert!(!skip_test_sync(call.clone()), "the default is real sync");
    let real = TestSyncPolicy::new(false);
    {
        let _skip = TestSyncPolicy::new(true);
        assert!(skip_test_sync(call.clone()));
        let child_call = call.clone();
        assert!(!std::thread::spawn(move || skip_test_sync(child_call))
            .join()
            .unwrap());
    }
    assert!(!skip_test_sync(call.clone()));
    let panic = std::panic::catch_unwind(|| {
        let _skip = TestSyncPolicy::new(true);
        panic!("exercise scope restoration");
    });
    assert!(panic.is_err());
    assert!(!skip_test_sync(call.clone()));
    assert_eq!(real.calls(), vec![call.clone(), call.clone()]);
    drop(real);
    assert!(!skip_test_sync(call));
}

#[cfg(unix)]
#[test]
fn test_sync_policy_skips_sync_without_skipping_writes_or_real_errors() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    assert!(sync_directory(&missing).is_err());
    {
        let _skip = TestSyncPolicy::new(true);
        assert!(sync_directory(&missing).is_ok());
        let path = temp.path().join("current.json");
        write_atomic(&path, b"written and renamed").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"written and renamed");
        assert!(write_atomic(&path.join("invalid-parent"), b"error").is_err());
    }
    assert!(sync_directory(&missing).is_err());
}

#[test]
fn external_commit_syncs_receipt_before_committed_markers_and_fold() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(temp.path());
    let events = temp.path().join("events.jsonl");
    let (mut transaction, _) = marker_path_contract_transaction(temp.path(), 3, events.clone());
    transaction.external_commit = Some(ExternalWorkspaceCommit {
        operation_id: "sync-order".to_string(),
        phase: ExternalWorkspaceCommitPhase::Prepared,
        reconciliation_work_items_path: None,
    });
    let receipt = external_workspace_commit_receipt_path(
        &transaction.current_path,
        &transaction.work_items_path,
        "sync-order",
    );
    let coordinator = pending_workspace_state_transaction_coordinator_path(&transaction);
    let mut markers = pending_workspace_state_transaction_paths(&transaction);
    markers.sort_by_key(|path| coordinator.as_ref() != Some(path));
    // Exclude directory creation from the publication sequence under test.
    for path in markers
        .iter()
        .chain([&receipt, &transaction.current_path, &events])
    {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
    let policy = TestSyncPolicy::new(false);
    write_workspace_state_transaction_markers(&transaction, true).unwrap();
    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &transaction.current_path,
            &transaction.work_items_path,
            "sync-order",
            ExternalWorkspaceCommitDecision::Commit,
        )
        .unwrap(),
        ExternalWorkspaceCommitResolution::Committed
    );
    let calls = policy.calls();
    let expected_files: Vec<_> = markers
        .iter()
        .cloned()
        .chain([receipt])
        .chain(markers.iter().cloned())
        .chain([events.clone(), transaction.current_path.clone()])
        .collect();
    let publication: Vec<_> = expected_files
        .iter()
        .flat_map(|path| {
            // Atomic replacements order the temp file before the rename; the
            // appended event journal keeps its full file sync.
            let file = if path == &events {
                SyncCall::File(path.clone())
            } else {
                SyncCall::FileBeforeRename(path.clone())
            };
            [
                file,
                SyncCall::Directory(path.parent().unwrap().to_path_buf()),
            ]
        })
        .collect();
    assert!(calls.starts_with(&publication), "{calls:?}");
    let cleanup: HashSet<_> = markers
        .iter()
        .map(|path| path.parent().unwrap().to_path_buf())
        .collect();
    assert_eq!(calls.len(), publication.len() + cleanup.len());
    assert_eq!(
        calls[publication.len()..]
            .iter()
            .map(|call| match call {
                SyncCall::Directory(path) => path.clone(),
                SyncCall::File(path) | SyncCall::FileBeforeRename(path) => {
                    panic!("unexpected file sync: {}", path.display())
                }
            })
            .collect::<HashSet<_>>(),
        cleanup
    );
}

#[test]
fn external_commit_rechecks_receipt_after_callback_before_publishing() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(temp.path());
    let events = temp.path().join("events.jsonl");
    let (mut transaction, _) = marker_path_contract_transaction(temp.path(), 3, events.clone());
    let current = &transaction.current_path;
    let works = &transaction.work_items_path;
    let operation = "receipt-recheck";
    transaction.external_commit = Some(ExternalWorkspaceCommit {
        operation_id: operation.into(),
        phase: ExternalWorkspaceCommitPhase::Prepared,
        reconciliation_work_items_path: None,
    });
    write_workspace_state_transaction_markers(&transaction, true).unwrap();

    let receipt_path = external_workspace_commit_receipt_path(current, works, operation);
    let mut good_receipt = Vec::new();
    let error = resolve_workspace_state_external_commit_at_locked_with_commit_hook(
        current,
        works,
        operation,
        ExternalWorkspaceCommitDecision::Commit,
        &[],
        None,
        |_| {
            good_receipt = fs::read(&receipt_path)?;
            let mut tampered: ExternalWorkspaceCommitReceipt =
                serde_json::from_slice(&good_receipt).unwrap();
            tampered.transaction_payload_hash = "different payload".into();
            fs::write(&receipt_path, serde_json::to_vec(&tampered).unwrap())?;
            Ok(())
        },
    )
    .unwrap_err();
    assert!(error
        .to_string()
        .contains("receipt changed before publication"));
    assert!(workspace_state_transaction_is_pending_at(current, works).unwrap());
    assert!(!events.exists());

    fs::write(&receipt_path, good_receipt).unwrap();
    assert_eq!(
        resolve_workspace_state_external_commit_at(
            current,
            works,
            operation,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .unwrap(),
        ExternalWorkspaceCommitResolution::Committed
    );
    assert!(!workspace_state_transaction_is_pending_at(current, works).unwrap());
    assert!(events.exists());
}

#[test]
fn jsonl_tail_probe_reads_only_the_last_byte_of_a_complete_log() {
    use std::io::{Cursor, Read, Seek, SeekFrom};

    struct Counted {
        input: Cursor<Vec<u8>>,
        read: usize,
    }
    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let count = self.input.read(buf)?;
            self.read += count;
            Ok(count)
        }
    }
    impl Seek for Counted {
        fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
            self.input.seek(from)
        }
    }
    let mut file = Counted {
        input: Cursor::new(b"{}\n".repeat(20_000)),
        read: 0,
    };
    assert_eq!(unterminated_jsonl_tail(&mut file).unwrap(), None);
    assert_eq!(file.read, 1);
    file.input.get_mut().extend([b'x'; 10_000]);
    let (offset, tail) = unterminated_jsonl_tail(&mut file).unwrap().unwrap();
    assert_eq!(offset, 60_000);
    assert_eq!(tail, vec![b'x'; 10_000]);
    assert!(file.read < 60_000, "the complete prefix need not be read");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("events.jsonl");
    fs::write(&path, b"{}\n{}").unwrap();
    repair_jsonl_tail(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"{}\n{}\n");
}

#[test]
fn local_close_recovery_reuses_only_strictly_validated_candidate_offsets() {
    let at = UtcTimestamp::UNIX_EPOCH;
    let inline = WorkEvent::new(WorkEventKind::Start, "work", at);
    let pause = WorkEvent::new(WorkEventKind::Pause, "work", at);
    let encoded = serialized_workspace_work_event_bytes(&inline).unwrap();
    let mut ledger = encoded.clone();
    ledger.extend(serialized_workspace_work_event_bytes(&pause).unwrap());
    let empty = WorkItemsProjection::empty(at);
    let mut projected = empty.clone();
    projected.apply_event(inline.clone());
    let path = Path::new("work-events-closed.jsonl");
    let cache = Mutex::new(None);
    let check = |projection: &WorkItemsProjection, path: &Path, bytes: &[u8]| {
        let mut decoded = 0;
        let selection = LocalCloseRecoveryFilter::new(projection).unwrap();
        let result = selection.select(Path::new("works.json"), path, bytes, &cache, |line| {
            decoded += 1;
            decode_machine_local_close_event(line)
        });
        (result, decoded)
    };
    let (events, decoded) = check(&projected, path, &ledger);
    assert_eq!(events.unwrap(), std::slice::from_ref(&pause));
    assert_eq!(decoded, 2);
    let (events, decoded) = check(&projected, path, &ledger);
    assert_eq!(events.unwrap(), std::slice::from_ref(&pause));
    assert_eq!(decoded, 1);
    let (events, decoded) = check(&empty, path, &ledger);
    assert_eq!(events.unwrap(), [inline.clone(), pause.clone()]);
    assert_eq!(decoded, 2);
    check(&projected, path, &ledger).0.unwrap();
    assert_eq!(check(&projected, Path::new("other.jsonl"), &ledger).1, 2);
    check(&projected, path, &ledger).0.unwrap();
    let mut bad = ledger.clone();
    let kind = bad
        .windows(7)
        .position(|bytes| bytes == b"\"start\"")
        .unwrap();
    bad[kind + 1..kind + 6].copy_from_slice(b"later");
    assert!(
        check(&projected, path, &bad).0.is_err(),
        "same-size unknown kind"
    );
    ledger.extend(encoded);
    assert_eq!(check(&projected, path, &ledger).1, 3);
    ledger.extend(b"not json\n");
    assert!(check(&projected, path, &ledger).0.is_err());
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("works.json");
    let path = temp.path().join("work-events-closed.jsonl");
    fs::write(
        &path,
        serialized_workspace_work_event_bytes(&pause).unwrap(),
    )
    .unwrap();
    let original = projected.clone();
    recover_unprojected_workspace_work_events_locked(&mut projected, &works, &path).unwrap();
    fs::remove_file(&path).unwrap();
    let mut restored = original.clone();
    assert!(
        !recover_unprojected_workspace_work_events_locked(&mut restored, &works, &path).unwrap()
    );
    assert_eq!(restored, original);
}

/// Compaction removes inline IDs without making their durable events unprojected.
#[test]
fn issue_5313_recovery_does_not_replay_compacted_local_history() {
    for first_kind in [
        WorkEventKind::Update,
        WorkEventKind::Pause,
        WorkEventKind::Done,
        WorkEventKind::Discard,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let works = temp.path().join("project-state/works.json");
        let ledger = temp.path().join("work-events-closed.jsonl");
        let at = "2026-10-12T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(at);
        let mut contents = String::new();
        for index in 0..100 {
            let mut event = WorkEvent::new(
                if index == 0 {
                    first_kind
                } else {
                    WorkEventKind::Update
                },
                "compacted-work",
                at + time::Duration::seconds(index),
            );
            event.id = format!("local-update-{index}");
            contents.push_str(&serde_json::to_string(&event).unwrap());
            contents.push('\n');
            projection.apply_event(event);
        }
        save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
        fs::write(&ledger, contents).unwrap();
        let mut compacted = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let before = compacted.clone();
        assert!(compacted.work_items[0].events_compacted_through().is_some());
        assert!(
            !recover_unprojected_workspace_work_events_locked(&mut compacted, &works, &ledger,)
                .unwrap()
        );
        assert_eq!(
            compacted, before,
            "recovery must preserve the compacted state"
        );
        if matches!(first_kind, WorkEventKind::Update | WorkEventKind::Pause) {
            // A pending lifecycle event can predate the compacted boundary.
            let pause = WorkEvent::new(WorkEventKind::Pause, "compacted-work", at);
            append_workspace_work_event_to_path(&ledger, &pause).unwrap();
            assert!(recover_unprojected_workspace_work_events_locked(
                &mut compacted,
                &works,
                &ledger
            )
            .unwrap());
            assert!(compacted.work_items[0]
                .events
                .iter()
                .any(|event| event.id == pause.id));
            if first_kind == WorkEventKind::Pause {
                assert!(compacted.work_items[0]
                    .events
                    .iter()
                    .any(|event| event.id == "local-update-0"));
            }
        }
    }
}

/// Pause a GUI cache decode; an independent process must still ensure a Work.
#[test]
fn issue_5313_gui_decode_allows_another_process_to_ensure() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let at = "2026-10-12T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let works = gwt_workspace_work_items_path_for_repo_path(&repo);
    let mut projection = WorkItemsProjection::empty(at);
    for index in 0..1000 {
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Start,
            format!("work-{index}"),
            at,
        ));
    }
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let child_repo = repo.clone();
    BEFORE_WORK_ITEMS_DECODE.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            run_issue_5313_ensure_child(&child_repo, &home);
        }));
    });
    let mut cache = WorkItemsCache::new();
    let (snapshot, profile) = cache.load_or_synthesize_shared(&repo).unwrap();
    assert!(!profile.cache_hit);
    assert_eq!(
        snapshot.work_items.len(),
        1000,
        "decode owns the earlier snapshot"
    );
    let (updated, profile) = cache.load_or_synthesize_shared(&repo).unwrap();
    assert!(
        !profile.cache_hit,
        "the writer invalidates the earlier signature"
    );
    assert_eq!(updated.work_items.len(), 1001);
}

fn run_issue_5313_ensure_child(repo: &Path, home: &Path) {
    let output = crate::process::hidden_command(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "workspace_projection::persistence::tests::issue_5313_ensure_child",
            "--nocapture",
        ])
        .env("GWT_ISSUE_5313_ENSURE_REPO", repo)
        .env("GWT_TEST_HOME", home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "child ensure failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn issue_5313_ensure_child() {
    let Ok(repo) = std::env::var("GWT_ISSUE_5313_ENSURE_REPO") else {
        return;
    };
    let _guard = lock_test_env();
    let _home = ScopedHome::set(Path::new(&std::env::var("GWT_TEST_HOME").unwrap()));
    let _deadline = crate::operation_deadline::ScopedOperationDeadline::enter(
        crate::operation_deadline::now() + Duration::from_secs(5),
    );
    // workspace.ensure uses this same atomic Work/assignment transaction.
    transact_workspace_state(Path::new(&repo), |projection, _, _| {
        projection.id = "child-work".to_string();
        projection
            .agents
            .push(assigned_agent("ensure-child", "codex", "child-work"));
        let mut event = WorkEvent::new(WorkEventKind::Start, "child-work", UtcTimestamp::now());
        event.agent_session_id = Some("ensure-child".to_string());
        Ok(((), vec![event]))
    })
    .expect("another process ensures a Work while GUI decode is paused");
}

fn issue_5335_projection_and_source(work_count: usize) -> (WorkItemsProjection, String) {
    let at = "2026-10-12T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(at);
    let mut source = String::new();
    for index in 0..work_count {
        let mut event = WorkEvent::new(WorkEventKind::Start, format!("work-{index}"), at);
        event.id = format!("event-{index}");
        source.push_str(&serde_json::to_string(&event).unwrap());
        source.push('\n');
        projection.apply_event(event);
    }
    (projection, source)
}

/// Public intake must release the lock before decoding a repository-scale snapshot.
#[test]
fn issue_5335_intake_decode_allows_another_process_to_ensure() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let works = gwt_workspace_work_items_path_for_repo_path(&repo);
    let (projection, _) = issue_5335_projection_and_source(1000);
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let incoming = serde_json::to_string(&WorkEvent::new(
        WorkEventKind::Start,
        "intake-work",
        UtcTimestamp::now(),
    ))
    .unwrap();
    let child_repo = repo.clone();
    BEFORE_WORK_ITEMS_DECODE.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            run_issue_5313_ensure_child(&child_repo, &home);
        }));
    });
    let error = crate::work_events_intake::ingest_work_events_content(&works, &incoming)
        .expect_err("the independent writer invalidates the prepared snapshot");
    assert!(error.to_string().contains("changed"), "{error}");
    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert_eq!(saved.work_items.len(), 1001);
    assert!(saved.work_items.iter().any(|item| item.id == "child-work"));
    assert!(!saved.work_items.iter().any(|item| item.id == "intake-work"));

    crate::work_events_intake::ingest_work_events_content(&works, &incoming)
        .expect("the next intake retries with the writer's snapshot");
    assert_eq!(
        load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap()
            .work_items
            .len(),
        1002
    );
}

/// Public rebuild must release the lock before decoding its Works snapshot.
#[test]
fn issue_5335_rebuild_decode_allows_another_process_to_ensure() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let works = gwt_workspace_work_items_path_for_repo_path(&repo);
    let (projection, source) = issue_5335_projection_and_source(1000);
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let child_repo = repo.clone();
    BEFORE_WORK_ITEMS_DECODE.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            run_issue_5313_ensure_child(&child_repo, &home);
        }));
    });
    let error = crate::work_events_intake::rebuild_work_events_with_shared_loader(
        &works,
        || {
            Ok((
                vec![crate::work_events_intake::SharedWorkEventsSource::new(
                    source.clone(),
                    None,
                )],
                (),
            ))
        },
        None,
        true,
    )
    .expect_err("decode-time writer invalidates the rebuild snapshot");
    assert!(error.to_string().contains("changed"), "{error}");
    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert_eq!(saved.work_items.len(), 1001);
    assert!(saved.work_items.iter().any(|item| item.id == "child-work"));
}

/// Snapshot precedes the lock-free loader, so its writer can never be overwritten.
#[test]
fn issue_5335_rebuild_loader_allows_writer_and_refuses_older_source_snapshot() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let works = gwt_workspace_work_items_path_for_repo_path(&repo);
    let (projection, source) = issue_5335_projection_and_source(1000);
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let before = fs::read(&works).unwrap();
    let mut writer_bytes = None;
    let error = crate::work_events_intake::rebuild_work_events_with_shared_loader(
        &works,
        || {
            run_issue_5313_ensure_child(&repo, &home);
            writer_bytes = Some(fs::read(&works).unwrap());
            Ok((
                vec![crate::work_events_intake::SharedWorkEventsSource::new(
                    source.clone(),
                    None,
                )],
                (),
            ))
        },
        None,
        true,
    )
    .expect_err("capturing Works after the loader would wrongly accept stale sources");
    assert!(error.to_string().contains("changed"), "{error}");
    let writer_bytes = writer_bytes.unwrap();
    assert_ne!(writer_bytes, before);
    assert_eq!(fs::read(&works).unwrap(), writer_bytes);
    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let child = saved
        .work_items
        .iter()
        .find(|item| item.id == "child-work")
        .unwrap();
    let retry_source = format!(
        "{source}{}\n",
        serde_json::to_string(&child.events[0]).unwrap()
    );
    crate::work_events_intake::rebuild_work_events_with_shared_loader(
        &works,
        || {
            Ok((
                vec![crate::work_events_intake::SharedWorkEventsSource::new(
                    retry_source,
                    None,
                )],
                (),
            ))
        },
        None,
        true,
    )
    .expect("the next complete-source snapshot includes the writer");
    assert_eq!(
        load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap()
            .work_items
            .len(),
        1001
    );
}

/// A durable close may advance without a corresponding projection save.
#[test]
fn issue_5335_rebuild_refuses_local_ledger_only_change_and_retries() {
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("works.json");
    let ledger = temp.path().join("work-events-closed.jsonl");
    let (projection, source) = issue_5335_projection_and_source(1);
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let before = fs::read(&works).unwrap();
    let close = WorkEvent::new(WorkEventKind::Done, "work-0", UtcTimestamp::now());
    let close_bytes = format!("{}\n", serde_json::to_string(&close).unwrap());
    let error = crate::work_events_intake::rebuild_work_events_with_shared_loader(
        &works,
        || {
            fs::write(&ledger, &close_bytes).unwrap();
            Ok((
                vec![crate::work_events_intake::SharedWorkEventsSource::new(
                    source.clone(),
                    None,
                )],
                (),
            ))
        },
        Some(&ledger),
        true,
    )
    .expect_err("ledger-only writes invalidate the prepared lifecycle snapshot");
    assert!(error.to_string().contains("changed"), "{error}");
    assert_eq!(fs::read(&works).unwrap(), before);
    assert_eq!(fs::read(&ledger).unwrap(), close_bytes.as_bytes());
    crate::work_events_intake::rebuild_work_events_with_shared_loader(
        &works,
        || {
            Ok((
                vec![crate::work_events_intake::SharedWorkEventsSource::new(
                    source, None,
                )],
                (),
            ))
        },
        Some(&ledger),
        true,
    )
    .expect("retry folds the durable machine-local close");
    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert_eq!(saved.work_items[0].completed_at, Some(close.updated_at));
}

/// Write-ahead repair decisions must not be replaced by an earlier refold.
#[test]
fn issue_5335_rebuild_refuses_detachments_only_change_and_retries() {
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(&temp.path().join("home"));
    let works = temp.path().join("works.json");
    let receipt = container_detachments_path(&works);
    let at = "2026-10-12T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-0", at);
    let container = WorkspaceExecutionContainerRef {
        branch: Some("work/issue-5335".into()),
        worktree_path: Some(temp.path().join("repo")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };
    event.execution_container = Some(container.clone());
    let source = serde_json::to_string(&event).unwrap();
    let mut projection = WorkItemsProjection::empty(at);
    projection.apply_event(event);
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let before = fs::read(&works).unwrap();
    let receipt_bytes = serde_json::to_vec(&BTreeMap::from([("work-0", vec![container])])).unwrap();
    let error = crate::work_events_intake::rebuild_work_events_with_shared_loader(
        &works,
        || {
            fs::write(&receipt, &receipt_bytes).unwrap();
            Ok((
                vec![crate::work_events_intake::SharedWorkEventsSource::new(
                    source.clone(),
                    None,
                )],
                (),
            ))
        },
        None,
        true,
    )
    .expect_err("repair-only writes invalidate the prepared snapshot");
    assert!(error.to_string().contains("changed"), "{error}");
    assert_eq!(fs::read(&works).unwrap(), before);
    assert_eq!(fs::read(&receipt).unwrap(), receipt_bytes);
    crate::work_events_intake::rebuild_work_events_with_shared_loader(
        &works,
        || {
            Ok((
                vec![crate::work_events_intake::SharedWorkEventsSource::new(
                    source, None,
                )],
                (),
            ))
        },
        None,
        true,
    )
    .expect("retry enforces the durable detachment receipt");
    assert!(load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap()
        .work_items[0]
        .execution_containers
        .is_empty());
}

/// Issue #4739: launch publication must repair the already-poisoned Work,
/// not require a separate workspace.ensure before the first update.
#[test]
fn launch_transaction_repairs_inactive_foreign_container_before_update() {
    // Tests normal launch authority and container detachment, not crash recovery.
    let _sync = TestSyncPolicy::new(true);
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(&temp.path().join("home"));
    let at = "2026-09-28T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    for issue in [4595, 4558, 4557, 4554] {
        let repo = temp.path().join(issue.to_string());
        fs::create_dir_all(&repo).unwrap();
        let branch = format!("work/issue-{issue}");
        let work_id = canonical_work_id(&repo, Some(&branch), Some(&repo)).unwrap();
        let old_id = "work-work-issue-2359-34a6ca7a";
        let own = WorkspaceExecutionContainerRef {
            branch: Some("work/issue-2359".into()),
            worktree_path: Some(repo.join("old")),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };
        let foreign = WorkspaceExecutionContainerRef {
            branch: Some(branch.clone()),
            worktree_path: Some(repo.clone()),
            ..own.clone()
        };
        let mut old = WorkEvent::new(WorkEventKind::Update, old_id, at);
        old.owner = Some("Issue #2359".into());
        old.status_category = Some(WorkspaceStatusCategory::Active);
        old.execution_container = Some(own.clone());
        let mut items = WorkItemsProjection::empty(at);
        items.apply_event(old.clone());
        old.id = Uuid::new_v4().to_string();
        old.execution_container = Some(foreign.clone());
        items.apply_event(old);
        let works_path = gwt_workspace_work_items_path_for_repo_path(&repo);
        save_workspace_work_items_projection_to_path(&works_path, &items).unwrap();

        transact_workspace_state(&repo, |projection, _, _| {
            projection.id = work_id.clone();
            projection.owner = Some(format!("Issue #{issue}"));
            let mut agent = assigned_agent("new-session", "codex", &work_id);
            agent.branch = Some(branch.clone());
            agent.worktree_path = Some(repo.clone());
            projection.agents.push(agent);
            let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, at);
            start.owner = projection.owner.clone();
            start.agent_session_id = Some("new-session".into());
            start.agent_id = Some("codex".into());
            start.execution_container = Some(foreign.clone());
            Ok(((), vec![start]))
        })
        .unwrap();
        let saved = load_workspace_work_items_from_path(&works_path)
            .unwrap()
            .unwrap();
        let old = saved
            .work_items
            .iter()
            .find(|item| item.id == old_id)
            .unwrap();
        assert_eq!(old.execution_containers, [own], "Issue #{issue}");
        assert_eq!(old.owner.as_deref(), Some("Issue #2359"));
        assert!(old.is_incomplete() && !old.discarded);
        assert!(container_detachments_path(&works_path).exists());

        let target = SessionBoundWorkspaceMutationTarget {
            project_state_root: repo.clone(),
            work_event_root: repo.clone(),
            session_id: "new-session".into(),
            branch_identity: branch,
            worktree_identity: repo,
            work_id,
            owner: Some(format!("Issue #{issue}")),
            agent_id: "codex".into(),
        };
        t812_apply_resolved_workspace_update(
            &target,
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: Some("first update after launch".into()),
                progress_summary: None,
                agent_session_id: Some("new-session".into()),
                agent_current_focus: None,
                agent_title_summary: None,
            },
        )
        .expect("new launch updates without an ambiguous foreign container");
    }
}

/// Issue #4739: a repair cannot steal live authority or discarded lineage.
#[test]
fn launch_transaction_preserves_live_work_and_discarded_container_history() {
    assert_launch_preserves_foreign_authority(false);
}

#[test]
fn launch_transaction_recovery_preserves_a_newer_live_assignment() {
    assert_launch_preserves_foreign_authority(true);
}

fn assert_launch_preserves_foreign_authority(recovering: bool) {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(&temp.path().join("home"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let at = "2026-09-28T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let branch = "work/issue-4595";
    let work_id = canonical_work_id(&repo, Some(branch), Some(&repo)).unwrap();
    let container = WorkspaceExecutionContainerRef {
        branch: Some(branch.into()),
        worktree_path: Some(repo.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };
    let mut items = WorkItemsProjection::empty(at);
    for id in ["live", "discarded"] {
        let mut event = WorkEvent::new(WorkEventKind::Update, id, at);
        event.execution_container = Some(container.clone());
        items.apply_event(event);
    }
    items
        .work_items
        .iter_mut()
        .find(|item| item.id == "discarded")
        .unwrap()
        .discarded = true;
    let works_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    save_workspace_work_items_projection_to_path(&works_path, &items).unwrap();
    let current_path = gwt_workspace_projection_path_for_repo_path(&repo);
    let (_, transaction) = build_workspace_state_transaction_locked(
        &current_path,
        &works_path,
        &gwt_repo_local_work_events_dir(&repo),
        &repo,
        false,
        |projection, _, _| {
            if !recovering {
                projection
                    .agents
                    .push(assigned_agent("live-session", "codex", "live"));
            }
            let mut agent = assigned_agent("new-session", "codex", &work_id);
            agent.branch = Some(branch.into());
            agent.worktree_path = Some(repo.clone());
            projection.agents.push(agent);
            let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, at);
            start.agent_session_id = Some("new-session".into());
            start.execution_container = Some(container.clone());
            Ok(((), vec![start]))
        },
    )
    .unwrap();
    write_pending_transaction_markers(&transaction);
    if recovering {
        // Only current changed after the marker: its newly-live assignment
        // must not be judged against the transaction's stale agent snapshot.
        let mut current = transaction.projection.clone();
        current
            .agents
            .push(assigned_agent("live-session", "codex", "live"));
        save_workspace_projection_to_path_unlocked(&current_path, &current).unwrap();
    }
    apply_workspace_state_transaction_locked(&current_path, &transaction, recovering, None)
        .unwrap();
    let saved = load_workspace_work_items_from_path(&works_path)
        .unwrap()
        .unwrap();
    for id in ["live", "discarded"] {
        let item = saved.work_items.iter().find(|item| item.id == id).unwrap();
        assert_eq!(item.execution_containers, std::slice::from_ref(&container));
    }
    assert!(!container_detachments_path(&works_path).exists());
    assert!(
        validate_session_bound_work_authority_uniqueness(
            &saved,
            &work_id,
            "new-session",
            branch,
            &repo,
            "launch",
        )
        .is_err(),
        "a live competing owner must remain fail-closed"
    );
}

#[test]
fn ordinary_workspace_saves_preserve_invalid_existing_state() {
    let tmp = tempfile::tempdir().unwrap();
    let current = tmp.path().join("current.json");
    let works = tmp.path().join("works.json");
    for original in [
        b"{\"updated_at\":".as_slice(),
        b"{\"future_schema\":true}".as_slice(),
    ] {
        fs::write(&current, original).unwrap();
        fs::write(&works, original).unwrap();
        assert!(save_workspace_projection_to_path(
            &current,
            &WorkspaceProjection::default_for_project(tmp.path()),
        )
        .is_err());
        assert!(save_workspace_work_items_projection_to_path(
            &works,
            &WorkItemsProjection::empty(UtcTimestamp::now()),
        )
        .is_err());
        assert_eq!(fs::read(&current).unwrap(), original);
        assert_eq!(fs::read(&works).unwrap(), original);
    }
}

#[test]
fn workspace_load_failures_report_the_affected_path() {
    let tmp = tempfile::tempdir().unwrap();
    let current = tmp.path().join("current.json");
    let works = tmp.path().join("works.json");
    fs::write(&current, b"{").unwrap();
    fs::create_dir(&works).unwrap();
    let current_error = load_workspace_projection_from_path(&current).unwrap_err();
    let works_error = load_workspace_work_items_from_path(&works).unwrap_err();
    assert!(current_error
        .to_string()
        .contains(&current.display().to_string()));
    assert!(works_error
        .to_string()
        .contains(&works.display().to_string()));
}

/// Issue #4703: repairing the projection must survive replay of its source.
#[test]
fn detached_foreign_container_stays_detached_after_intake_and_rebuild() {
    let _guard = lock_test_env();
    let tmp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(&tmp.path().join("home"));
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let own = WorkspaceExecutionContainerRef {
        branch: Some("work/old".into()),
        worktree_path: Some(repo.join("old")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };
    let foreign = WorkspaceExecutionContainerRef {
        branch: Some("work/new".into()),
        worktree_path: Some(repo.join("new")),
        ..own.clone()
    };
    let at = "2026-09-01T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(at);
    let mut source = String::new();
    for (id, container) in [("old", &own), ("new", &foreign), ("old", &foreign)] {
        let mut event = WorkEvent::new(WorkEventKind::Update, id, at);
        event.owner = Some("Issue #2359".into());
        event.execution_container = Some(container.clone());
        source.push_str(&serde_json::to_string(&event).unwrap());
        source.push('\n');
        projection.apply_event(event);
    }
    save_workspace_work_items_projection_to_path(&path, &projection).unwrap();
    let original_bytes = fs::read(&path).unwrap();
    assert_eq!(
        detach_foreign_container_refs(&repo, "new", &["old".into()], |container| {
            workspace_execution_container_same(container, &foreign)
        })
        .unwrap(),
        ["old"]
    );
    let assert_detached = || {
        let loaded = load_workspace_work_items_from_path(&path).unwrap().unwrap();
        let old = loaded
            .work_items
            .iter()
            .find(|item| item.id == "old")
            .unwrap();
        assert_eq!(old.execution_containers, std::slice::from_ref(&own));
        assert!(old.is_incomplete() && !old.discarded);
        assert_eq!(old.owner.as_deref(), Some("Issue #2359"));
        let new = loaded
            .work_items
            .iter()
            .find(|item| item.id == "new")
            .unwrap();
        assert_eq!(new.execution_containers, std::slice::from_ref(&foreign));
    };
    assert_detached();
    // Board milestone refresh uses this transaction even when its callback
    // produces no event. An unprojected close event refolds retained history.
    let detached = load_workspace_work_items_from_path(&path).unwrap().unwrap();
    let receipt = container_detachments_path(&path);
    let held_receipt = receipt.with_extension("held");
    let close = WorkEvent::new(WorkEventKind::Done, "unrelated", at);
    fs::write(
        path.with_file_name("work-events-closed.jsonl"),
        format!("{}\n", serde_json::to_string(&close).unwrap()),
    )
    .unwrap();
    for with_receipt in [false, true] {
        if !with_receipt {
            fs::rename(&receipt, &held_receipt).unwrap();
        }
        save_workspace_work_items_projection_to_path(&path, &detached).unwrap();
        transact_workspace_state(&repo, |_, items, _| {
            let old = items
                .work_items
                .iter()
                .find(|item| item.id == "old")
                .unwrap();
            assert_eq!(
                old.execution_containers.len(),
                if with_receipt { 1 } else { 2 }
            );
            Ok(((), Vec::new()))
        })
        .unwrap();
        if !with_receipt {
            fs::rename(&held_receipt, &receipt).unwrap();
        }
    }
    assert_detached();
    // Simulate an interrupted write-ahead repair: the receipt commits, but
    // works.json still has its old bytes. A pre-existing cache must miss even
    // though that projection file does not change when the receipt appears.
    fs::rename(&receipt, &held_receipt).unwrap();
    fs::write(&path, &original_bytes).unwrap();
    let mut cache = WorkItemsCache::new();
    cache.load_or_synthesize(&repo).unwrap();
    fs::rename(&held_receipt, &receipt).unwrap();
    let cached = cache.load_or_synthesize(&repo).unwrap();
    assert_eq!(
        cache.parse_count, 2,
        "receipt commit invalidates cached refs"
    );
    assert_eq!(
        cached
            .work_items
            .iter()
            .find(|item| item.id == "old")
            .unwrap()
            .execution_containers,
        std::slice::from_ref(&own)
    );
    crate::work_events_intake::ingest_work_events_content(&path, &source).unwrap();
    assert_detached();
    // The repair must survive loss of the disposable projection too.
    fs::remove_file(&path).unwrap();
    crate::work_events_intake::rebuild_work_events_paths(
        &path,
        [&*source],
        Some(&path.with_file_name("work-events-closed.jsonl")),
    )
    .unwrap();
    assert_detached();
    // An unreadable decision is not a corrupt projection that rebuild may drop.
    fs::write(&receipt, b"{broken").unwrap();
    let error =
        crate::work_events_intake::rebuild_work_events_paths(&path, [&*source], None).unwrap_err();
    assert!(error.to_string().contains("container detachments"));
}

/// Build one Work item carrying `events` inline events, as a legacy
/// uncompacted projection written before Issue #4508.
fn legacy_uncompacted_work_item(
    id: &str,
    owner: &str,
    events: usize,
    started_at: UtcTimestamp,
) -> WorkItem {
    let mut projection = WorkItemsProjection::empty(started_at);
    let mut start = WorkEvent::new(WorkEventKind::Start, id, started_at);
    start.title = Some(format!("owner {owner}"));
    start.owner = Some(owner.to_string());
    projection.apply_event(start);
    for index in 1..events {
        let mut update = WorkEvent::new(
            WorkEventKind::Update,
            id,
            started_at + time::Duration::seconds(index as i64),
        );
        update.progress_summary = Some(format!("{id} update {index}"));
        projection.apply_event(update);
    }
    projection.work_items.pop().expect("work item")
}

/// Issue #4508 AC-2: the projection that exists on disk today carries a fully
/// uncompacted history. Loading it must keep every Work item and its owner.
#[test]
fn legacy_uncompacted_works_json_loads_with_every_work_item_and_owner_intact() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let started_at = "2026-09-01T00:00:00Z"
        .parse::<UtcTimestamp>()
        .expect("timestamp");

    let items = (0..40)
        .map(|index| {
            legacy_uncompacted_work_item(
                &format!("work-{index}"),
                &format!("#{}", 4000 + index),
                MAX_INLINE_WORK_EVENTS * 8,
                started_at + time::Duration::hours(index as i64),
            )
        })
        .collect::<Vec<_>>();
    let expected_owners = items
        .iter()
        .map(|item| (item.id.clone(), item.owner.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    let legacy = WorkItemsProjection {
        updated_at: started_at,
        work_items: items,
    };
    // Written the pre-#4508 way so the fixture really is an uncompacted file.
    std::fs::write(
        &work_items_path,
        serde_json::to_vec_pretty(&legacy).expect("serialize legacy projection"),
    )
    .expect("write legacy works.json");

    let loaded = load_workspace_work_items_from_path(&work_items_path)
        .expect("load legacy works.json")
        .expect("projection");

    let loaded_owners = loaded
        .work_items
        .iter()
        .map(|item| (item.id.clone(), item.owner.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        loaded_owners, expected_owners,
        "compaction must not lose a Work item or its owner"
    );
    for item in &loaded.work_items {
        assert!(
            item.events.len() <= MAX_INLINE_WORK_EVENTS,
            "{} kept {} inline events",
            item.id,
            item.events.len()
        );
        assert!(item.progress_summary.is_some());
    }
}

/// Issue #4508 AC-6: the field inventory `WorkItem` carried before inline
/// compaction shipped, read with `deny_unknown_fields` exactly as the real
/// `WorkItem` is. It stands in for a binary that does not contain this change:
/// on 2026-09-19 one added field in `works.json` stopped `workspace.*` across
/// every running gwt on the host, so a compacted projection has to stay inside
/// this inventory.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct PreCompactionWorkItem {
    id: String,
    title: serde_json::Value,
    #[serde(default)]
    intent: serde_json::Value,
    #[serde(default)]
    summary: serde_json::Value,
    #[serde(default)]
    progress_summary: serde_json::Value,
    status_category: serde_json::Value,
    #[serde(default)]
    owner: serde_json::Value,
    created_at: serde_json::Value,
    updated_at: serde_json::Value,
    #[serde(default)]
    completed_at: serde_json::Value,
    #[serde(default)]
    agents: serde_json::Value,
    #[serde(default)]
    execution_containers: serde_json::Value,
    #[serde(default)]
    board_refs: serde_json::Value,
    #[serde(default)]
    related_work_item_ids: serde_json::Value,
    #[serde(default)]
    events: serde_json::Value,
    #[serde(default)]
    legacy_metadata_snapshot: Option<Box<PreCompactionWorkItem>>,
    #[serde(default)]
    legacy_metadata_authoritative: serde_json::Value,
    #[serde(default)]
    legacy_metadata_snapshot_at: serde_json::Value,
    #[serde(default)]
    duplicate_event_containers: serde_json::Value,
    #[serde(default)]
    discarded: serde_json::Value,
    #[serde(default)]
    discarded_at: serde_json::Value,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct PreCompactionProjection {
    updated_at: serde_json::Value,
    #[serde(default)]
    work_items: Vec<PreCompactionWorkItem>,
}

/// Issue #4508 AC-6: a `works.json` written after compaction must still load
/// in a reader that predates it. Compaction is only allowed to remove history,
/// never to widen the schema.
#[test]
fn a_compacted_works_json_still_loads_in_a_reader_that_predates_compaction() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let started_at = "2026-09-01T00:00:00Z"
        .parse::<UtcTimestamp>()
        .expect("timestamp");

    let projection = WorkItemsProjection {
        updated_at: started_at,
        work_items: vec![legacy_uncompacted_work_item(
            "work-forward-compat",
            "#4508",
            MAX_INLINE_WORK_EVENTS * 6,
            started_at,
        )],
    };
    save_workspace_work_items_projection_to_path(&work_items_path, &projection).expect("save");

    let reloaded = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("projection");
    let item = &reloaded.work_items[0];
    assert_eq!(item.events.len(), MAX_INLINE_WORK_EVENTS);
    assert!(
        item.legacy_metadata_authoritative && item.legacy_metadata_snapshot_at.is_some(),
        "the fixture must really have been compacted"
    );

    let written = std::fs::read_to_string(&work_items_path).expect("read works.json");
    let legacy: PreCompactionProjection = serde_json::from_str(&written)
        .expect("a binary that predates compaction must still read works.json");
    assert_eq!(legacy.work_items.len(), 1);
    assert_eq!(legacy.work_items[0].id, "work-forward-compat");
}

/// Issue #4508 AC-4: what `WorkItemsCache` keeps resident must be bounded by
/// the inline cap, not by how many events the project ever recorded.
#[test]
fn work_items_cache_residency_is_bounded_by_the_inline_event_cap() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let current_path = tmp.path().join("current.json");
    let journal_path = tmp.path().join("journal.jsonl");
    let project_root = tmp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("repo dir");
    let started_at = "2026-09-01T00:00:00Z"
        .parse::<UtcTimestamp>()
        .expect("timestamp");

    let mut resident = Vec::new();
    for (label, events_per_item) in [
        ("small", MAX_INLINE_WORK_EVENTS * 4),
        ("large", MAX_INLINE_WORK_EVENTS * 40),
    ] {
        let work_items_path = tmp.path().join(format!("{label}-works.json"));
        let projection = WorkItemsProjection {
            updated_at: started_at,
            work_items: (0..4)
                .map(|index| {
                    legacy_uncompacted_work_item(
                        &format!("work-{index}"),
                        &format!("#{}", 4000 + index),
                        events_per_item,
                        started_at + time::Duration::hours(index as i64),
                    )
                })
                .collect(),
        };
        std::fs::write(
            &work_items_path,
            serde_json::to_vec_pretty(&projection).expect("serialize"),
        )
        .expect("write works.json");

        let mut cache = WorkItemsCache::new();
        let (loaded, _) = cache
            .load_or_synthesize_shared_from_paths(
                &work_items_path,
                &current_path,
                &journal_path,
                &project_root,
            )
            .expect("load");
        assert_eq!(cache.parse_count, 1);
        assert_eq!(loaded.work_items.len(), 4);
        resident.push(loaded.inline_event_count());
    }

    assert_eq!(
        resident[0], resident[1],
        "a project with ten times the history must not cost ten times the residency"
    );
    assert!(resident[1] <= 4 * MAX_INLINE_WORK_EVENTS);
}

/// Issue #4508 AC-1: an immutable source keeps offering events that compaction
/// already folded away. Re-ingesting it must not re-grow the history, and must
/// not report the projection as changed.
#[test]
fn reingesting_a_compacted_source_neither_regrows_history_nor_rewrites_the_projection() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let started_at = "2026-09-01T00:00:00Z"
        .parse::<UtcTimestamp>()
        .expect("timestamp");

    let mut events = Vec::new();
    let mut start = WorkEvent::new(WorkEventKind::Start, "work-reingest", started_at);
    start.title = Some("Re-ingest owner".to_string());
    start.owner = Some("#4508".to_string());
    events.push(start);
    for index in 1..(MAX_INLINE_WORK_EVENTS * 3) {
        let mut update = WorkEvent::new(
            WorkEventKind::Update,
            "work-reingest",
            started_at + time::Duration::seconds(index as i64),
        );
        update.progress_summary = Some(format!("update {index}"));
        events.push(update);
    }
    let source = events
        .iter()
        .map(|event| serde_json::to_string(event).expect("encode event"))
        .collect::<Vec<_>>()
        .join("\n");

    let first = crate::work_events_intake::ingest_work_events_content(&work_items_path, &source)
        .expect("first ingest");
    assert_eq!(first.applied, events.len());

    let after_first = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("projection");
    assert_eq!(after_first.inline_event_count(), MAX_INLINE_WORK_EVENTS);
    let bytes_after_first = std::fs::metadata(&work_items_path).expect("stat").len();

    let second = crate::work_events_intake::ingest_work_events_content(&work_items_path, &source)
        .expect("second ingest");
    assert_eq!(
        second.applied, 0,
        "a source whose events are already folded applies nothing"
    );

    let after_second = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("projection");
    assert_eq!(after_second.inline_event_count(), MAX_INLINE_WORK_EVENTS);
    assert_eq!(
        std::fs::metadata(&work_items_path).expect("stat").len(),
        bytes_after_first,
        "re-ingesting a folded source must not rewrite works.json"
    );
    let item = &after_second.work_items[0];
    assert_eq!(item.id, "work-reingest");
    assert_eq!(item.owner.as_deref(), Some("#4508"));
    assert_eq!(item.created_at, started_at);
}

// SPEC-2359 close-latency root fix: the works.json cache must stop
// re-parsing unchanged files, observe content changes, and never cache a
// synthesized fallback against a missing works.json.
#[test]
fn work_items_cache_reuses_unchanged_file_and_reparses_on_change() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let current_path = tmp.path().join("current.json");
    let journal_path = tmp.path().join("journal.jsonl");
    let project_root = tmp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("repo dir");

    let now = UtcTimestamp::now();
    let mut projection = super::WorkItemsProjection::empty(now);
    projection.apply_event(sample_work_event("work-1", now));
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works.json");

    let mut cache = super::WorkItemsCache::new();
    let first = cache
        .load_or_synthesize_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            &project_root,
        )
        .expect("first load");
    assert_eq!(first.work_items.len(), 1);
    assert_eq!(cache.parse_count, 1);

    let second = cache
        .load_or_synthesize_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            &project_root,
        )
        .expect("second load");
    assert_eq!(second.work_items.len(), 1);
    assert_eq!(
        cache.parse_count, 1,
        "unchanged works.json must not re-parse"
    );

    // Grow the file (extra item) so mtime granularity cannot mask the change.
    projection.apply_event(sample_work_event(
        "work-2",
        now + time::Duration::seconds(1),
    ));
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("resave works.json");
    let third = cache
        .load_or_synthesize_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            &project_root,
        )
        .expect("third load");
    assert_eq!(third.work_items.len(), 2, "changed works.json must reload");
    assert_eq!(cache.parse_count, 2);
}

#[test]
fn issue_3777_work_items_cache_evicts_a_closed_project_projection() {
    let _guard = lock_test_env();
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let project_root = tmp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("repo dir");
    let _home = ScopedHome::set(&home);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&project_root);

    let now = UtcTimestamp::now();
    let mut projection = super::WorkItemsProjection::empty(now);
    projection.apply_event(sample_work_event("work-3777-evict", now));
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works.json");

    let mut cache = super::WorkItemsCache::new();
    let (loaded, _) = cache
        .load_or_synthesize_shared(&project_root)
        .expect("load cached projection");
    let retained = std::sync::Arc::downgrade(&loaded);
    drop(loaded);
    assert!(
        retained.upgrade().is_some(),
        "the cache owns the parsed projection before project close"
    );

    assert!(cache.evict(&project_root));
    assert!(
        retained.upgrade().is_none(),
        "eviction must release the parsed projection owned only by the cache"
    );
    assert!(
        !cache.evict(&project_root),
        "evicting an already-absent project is a no-op"
    );
}

#[test]
fn issue_3777_work_items_cache_does_not_attach_a_newer_signature_to_an_older_projection() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    let _home = ScopedHome::set(&home);
    let now = "2026-08-29T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    record_workspace_work_event(&repo, sample_work_event("work-a", now))
        .expect("seed projection A");

    let writer_repo = repo.clone();
    set_after_profiled_work_items_load(move || {
        record_workspace_work_event(
            &writer_repo,
            sample_work_event("work-b", now + time::Duration::seconds(1)),
        )
        .expect("writer publishes projection B after reader releases the project lock");
    });

    let mut cache = WorkItemsCache::new();
    let (first, first_profile) = cache
        .load_or_synthesize_shared(&repo)
        .expect("reader returns projection A");
    assert!(!first_profile.cache_hit);
    assert_eq!(first.work_items.len(), 1, "first reader owns projection A");

    let (second, second_profile) = cache
        .load_or_synthesize_shared(&repo)
        .expect("next reader observes projection B");
    assert!(
        !second_profile.cache_hit,
        "projection A must not be cached with projection B's file signature"
    );
    assert_eq!(
        second.work_items.len(),
        2,
        "a cache miss must reload the writer's projection B"
    );
}

#[test]
fn work_items_loader_classifies_malformed_and_incompatible_json() {
    let temp = tempfile::tempdir().expect("tempdir");
    let malformed_path = temp.path().join("malformed.json");
    std::fs::write(&malformed_path, b"{\"work_items\":").expect("write malformed json");
    assert!(matches!(
        load_workspace_work_items_from_path(&malformed_path),
        Err(GwtError::WorkspaceStateLoad(WorkspaceStateLoadError {
            kind: crate::WorkspaceStateLoadErrorKind::Malformed,
            ..
        }))
    ));

    let incompatible_path = temp.path().join("incompatible.json");
    let now = "2026-07-16T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(now);
    let container = WorkspaceExecutionContainerRef {
        branch: Some("feature/future-loader".to_string()),
        worktree_path: Some(temp.path().join("future-loader")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-future-loader", now);
    event.agent_session_id = Some("session-future-loader".to_string());
    event.agent_id = Some("codex".to_string());
    event.execution_container = Some(container.clone());
    projection.apply_event(event);
    let legacy_snapshot = projection.work_items[0].clone();
    projection.work_items[0].legacy_metadata_snapshot = Some(Box::new(legacy_snapshot));
    let mut duplicate_event = WorkEvent::new(
        WorkEventKind::Update,
        "work-future-loader",
        now + time::Duration::seconds(1),
    );
    duplicate_event.execution_container = Some(container.clone());
    projection.work_items[0].duplicate_event_containers.insert(
        "duplicate-event".to_string(),
        vec![
            DuplicateWorkEventProvenance::Event(Box::new(duplicate_event)),
            DuplicateWorkEventProvenance::LegacyContainer(container),
        ],
    );
    let compatible = serde_json::to_value(&projection).expect("projection json");
    let mut incompatible = compatible.clone();
    incompatible["work_items"][0]["status_category"] =
        serde_json::Value::String("future_state".to_string());
    std::fs::write(
        &incompatible_path,
        serde_json::to_vec_pretty(&incompatible).expect("incompatible json"),
    )
    .expect("write incompatible json");
    assert!(matches!(
        load_workspace_work_items_from_path(&incompatible_path),
        Err(GwtError::WorkspaceStateLoad(WorkspaceStateLoadError {
            kind: crate::WorkspaceStateLoadErrorKind::IncompatibleSchema,
            ..
        }))
    ));

    let unknown_cases = [
        ("top-level", vec![]),
        ("work-item", vec!["work_items", "0"]),
        ("work-event", vec!["work_items", "0", "events", "0"]),
        ("work-agent", vec!["work_items", "0", "agents", "0"]),
        (
            "work-container",
            vec!["work_items", "0", "execution_containers", "0"],
        ),
        (
            "event-container",
            vec!["work_items", "0", "events", "0", "execution_container"],
        ),
        (
            "legacy-snapshot",
            vec!["work_items", "0", "legacy_metadata_snapshot"],
        ),
        (
            "duplicate-event",
            vec![
                "work_items",
                "0",
                "duplicate_event_containers",
                "duplicate-event",
                "0",
            ],
        ),
        (
            "duplicate-container",
            vec![
                "work_items",
                "0",
                "duplicate_event_containers",
                "duplicate-event",
                "1",
            ],
        ),
    ];
    for (label, path) in unknown_cases {
        let mut value = compatible.clone();
        let mut target = &mut value;
        for component in path {
            target = if let Ok(index) = component.parse::<usize>() {
                &mut target[index]
            } else {
                &mut target[component]
            };
        }
        target
            .as_object_mut()
            .expect("unknown field target must be an object")
            .insert(
                "future_schema_field".to_string(),
                serde_json::json!({ "preserve": true }),
            );
        let path = temp.path().join(format!("unknown-{label}.json"));
        let original = serde_json::to_vec_pretty(&value).expect("unknown field json");
        std::fs::write(&path, &original).expect("write unknown field json");

        assert!(matches!(
            load_workspace_work_items_from_path(&path),
            Err(GwtError::WorkspaceStateLoad(WorkspaceStateLoadError {
                kind: crate::WorkspaceStateLoadErrorKind::IncompatibleSchema,
                ..
            }))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
}

// ---------------------------------------------------------------------
// SPEC-2359 T-820/T-821 (US-88 / FR-557): release A is a reader-first
// compatibility boundary. Direct Work-event JSONL records may carry a future
// kind or additive top-level fields and must roundtrip opaquely, while every
// projection / transaction / identity-container schema stays strict.
// ---------------------------------------------------------------------

const T820_MIXED_EVENT_LOG: &str = concat!(
    r#"{ "id":"event-known-start", "work_item_id":"work-mixed-version", "kind":"start", "title":"Known title", "status_category":"active", "updated_at":"2026-07-22T02:00:00Z" }"#,
    "\n",
    r#"{"id":"event-known-additive","work_item_id":"work-mixed-version","kind":"update","summary":"Known update with a future field","updated_at":"2026-07-22T02:01:00Z","future_event_field":{"nested":[1,"two",true]}}"#,
    "\n",
    r#"{ "id":"event-future-correction", "work_item_id":"work-mixed-version", "kind":"correction", "corrects_event_ids":["event-known-start"], "patch":{"title":"Corrected by release B"}, "updated_at":"2026-07-22T02:02:00Z" }"#,
    "\n",
);

fn t820_roundtrip_work_event_log(source: &Path, destination: &Path) -> Result<()> {
    let records = read_workspace_work_event_records_from_path(source)?;
    append_workspace_work_event_records_to_path(destination, &records)
}

#[test]
fn mixed_version_event_log_roundtrips_unknown_kind_and_fields_byte_exact() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("source.jsonl");
    let destination = temp.path().join("roundtrip.jsonl");
    fs::write(&source, T820_MIXED_EVENT_LOG.as_bytes()).expect("write mixed event log");

    t820_roundtrip_work_event_log(&source, &destination)
        .expect("release A must roundtrip future event records opaquely");

    let roundtripped = fs::read(&destination).expect("read roundtripped log");
    assert_eq!(
        roundtripped,
        T820_MIXED_EVENT_LOG.as_bytes(),
        "unknown kind, unknown field values, key order, and original event bytes must survive"
    );
    let source_values = T820_MIXED_EVENT_LOG
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("source JSON value"))
        .collect::<Vec<_>>();
    let roundtrip_values = String::from_utf8(roundtripped)
        .expect("roundtrip UTF-8")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("roundtrip JSON value"))
        .collect::<Vec<_>>();
    assert_eq!(
        roundtrip_values, source_values,
        "JSON values must be lossless"
    );
}

#[test]
fn preserve_workspace_work_event_log_keeps_raw_records_visible_without_changing_source() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("source.jsonl");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    let original = format!("\t{}  ", T820_MIXED_EVENT_LOG.trim_end());
    fs::write(&source, &original).expect("write mixed source without final newline");

    let paths = crate::workspace_projection::preserve_workspace_work_event_log_as_shards(
        &source,
        &events_dir,
    )
    .expect("preserve future-compatible raw events");

    assert_eq!(paths.len(), 3);
    for (path, line) in paths.iter().zip(original.split('\n')) {
        let value: serde_json::Value = serde_json::from_str(line).expect("source JSON");
        assert_eq!(
            *path,
            gwt_work_event_shard_path(&events_dir, value["id"].as_str().unwrap())
        );
        assert_eq!(fs::read(path).unwrap(), format!("{line}\n").as_bytes());
    }
    let records = read_workspace_work_event_shard_records_from_dir(&events_dir)
        .expect("ordinary reader sees all preserved events");
    assert_eq!(records.len(), 3);
    assert_eq!(
        records
            .into_iter()
            .filter_map(WorkEventLogRecord::into_known_event)
            .count(),
        2,
        "future kind remains opaque while known events remain visible"
    );
    assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
}

#[test]
fn preserve_workspace_work_event_log_makes_flat_shard_canonical_and_is_idempotent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    fs::create_dir_all(&events_dir).unwrap();
    let original = T820_MIXED_EVENT_LOG.lines().nth(1).unwrap().to_string() + "\n";
    let canonical = gwt_work_event_shard_path(&events_dir, "event-known-additive");
    let source = events_dir.join(canonical.file_name().unwrap());
    fs::write(&source, &original).unwrap();

    for input in [&source, &source, &canonical] {
        assert_eq!(
            preserve_workspace_work_event_log_as_shards(input, &events_dir).unwrap(),
            vec![canonical.clone()]
        );
        assert_eq!(fs::read(&canonical).unwrap(), original.as_bytes());
        assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
    }
    assert_eq!(
        fs::read_dir(canonical.parent().unwrap()).unwrap().count(),
        1
    );
}

#[test]
fn preserve_workspace_work_event_log_deduplicates_identical_records() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("source.jsonl");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    let line = T820_MIXED_EVENT_LOG.lines().next().unwrap();
    let original = format!("{line}\n\n{line}\n");
    fs::write(&source, &original).unwrap();

    let paths = preserve_workspace_work_event_log_as_shards(&source, &events_dir).unwrap();

    assert_eq!(paths.len(), 1);
    assert_eq!(fs::read(&paths[0]).unwrap(), format!("{line}\n").as_bytes());
    assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
}

#[test]
fn preserve_workspace_work_event_log_rejects_invalid_batch_before_publication() {
    let line = T820_MIXED_EVENT_LOG.lines().next().unwrap();
    for invalid in [
        "{\"id\":",
        r#"{"id":"bad","kind":"update","work_item_id":{},"updated_at":"2026-07-22T02:00:00Z"}"#,
    ] {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source.jsonl");
        let events_dir = temp.path().join("repo/.gwt/work/events");
        let original = format!("{line}\n{invalid}");
        fs::write(&source, &original).unwrap();

        assert!(preserve_workspace_work_event_log_as_shards(&source, &events_dir).is_err());
        assert!(!events_dir.exists(), "valid prefix must not be published");
        assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
    }
}

#[test]
fn preserve_workspace_work_event_log_rejects_divergent_batch_before_publication() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("source.jsonl");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    let line = T820_MIXED_EVENT_LOG.lines().next().unwrap();
    let original = format!("{line}\n{}\n", line.replace("Known title", "Changed title"));
    fs::write(&source, &original).unwrap();

    let error = preserve_workspace_work_event_log_as_shards(&source, &events_dir).unwrap_err();

    assert!(error.to_string().contains("divergent"), "{error}");
    assert!(!events_dir.exists());
    assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
}

#[test]
fn preserve_workspace_work_event_log_rejects_existing_conflict_before_any_publication() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("source.jsonl");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    fs::write(&source, T820_MIXED_EVENT_LOG).unwrap();
    let conflict = gwt_work_event_shard_path(&events_dir, "event-future-correction");
    fs::create_dir_all(conflict.parent().unwrap()).unwrap();
    let conflicting_bytes = b"existing immutable bytes\n";
    fs::write(&conflict, conflicting_bytes).unwrap();

    let error = preserve_workspace_work_event_log_as_shards(&source, &events_dir).unwrap_err();

    assert!(error.to_string().contains("divergent"), "{error}");
    assert_eq!(fs::read(&conflict).unwrap(), conflicting_bytes);
    assert!(!gwt_work_event_shard_path(&events_dir, "event-known-start").exists());
    assert_eq!(fs::read(&source).unwrap(), T820_MIXED_EVENT_LOG.as_bytes());
}

#[cfg(unix)]
#[test]
fn a_deleted_worktree_is_the_same_place_through_a_link() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let same = |left: PathBuf, right: PathBuf| {
        session_bound_paths_match(Some(&left), Some(&right)).unwrap()
    };

    assert!(same(link.join("gone/tree"), real.join("gone/tree")));
    assert!(!same(link.join("gone/tree"), real.join("gone/other")));
    assert!(!same(link.join("gone"), real.join("gone/tree")));
    // One side is still there, so the two are not the same worktree.
    std::fs::create_dir(real.join("kept")).unwrap();
    assert!(!same(link.join("gone"), real.join("kept")));
}

#[cfg(unix)]
#[test]
fn preserve_workspace_work_event_log_rejects_symlinked_source_and_managed_parents() {
    for linked_component in ["source", ".gwt", "work", "events"] {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp
            .path()
            .join("source-repo/.gwt/work/events/source.jsonl");
        let events_dir = temp.path().join("destination/.gwt/work/events");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, T820_MIXED_EVENT_LOG).unwrap();
        let indirect = if linked_component == "source" {
            source.clone()
        } else {
            source
                .ancestors()
                .find(|path| {
                    path.file_name()
                        .is_some_and(|name| name == linked_component)
                })
                .unwrap()
                .to_path_buf()
        };
        let external = temp.path().join("external");
        fs::rename(&indirect, &external).unwrap();
        std::os::unix::fs::symlink(&external, &indirect).unwrap();

        assert!(
            preserve_workspace_work_event_log_as_shards(&source, &events_dir).is_err(),
            "must reject indirect {linked_component} source"
        );
        assert!(!events_dir.exists());
        assert_eq!(fs::read(&source).unwrap(), T820_MIXED_EVENT_LOG.as_bytes());
    }
}

#[cfg(unix)]
#[test]
fn preserve_workspace_work_event_log_rejects_symlinked_destination_before_any_publication() {
    for linked_component in [".gwt", "work", "events", "bucket", "shard"] {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = temp.path().join("source.jsonl");
        let events_dir = temp.path().join("destination/.gwt/work/events");
        fs::write(&source, T820_MIXED_EVENT_LOG).unwrap();
        let last = gwt_work_event_shard_path(&events_dir, "event-future-correction");
        fs::create_dir_all(last.parent().unwrap()).unwrap();
        let indirect = match linked_component {
            "shard" => last.clone(),
            "bucket" => last.parent().unwrap().to_path_buf(),
            _ => last
                .ancestors()
                .find(|path| {
                    path.file_name()
                        .is_some_and(|name| name == linked_component)
                })
                .unwrap()
                .to_path_buf(),
        };
        let external = temp.path().join("external");
        if linked_component == "shard" {
            fs::write(&external, b"external user bytes").unwrap();
        } else {
            fs::rename(&indirect, &external).unwrap();
        }
        std::os::unix::fs::symlink(&external, &indirect).unwrap();

        assert!(
            preserve_workspace_work_event_log_as_shards(&source, &events_dir).is_err(),
            "must reject indirect {linked_component} destination"
        );
        assert!(!gwt_work_event_shard_path(&events_dir, "event-known-start").exists());
        assert_eq!(fs::read(&source).unwrap(), T820_MIXED_EVENT_LOG.as_bytes());
        if linked_component == "shard" {
            assert_eq!(fs::read(&external).unwrap(), b"external user bytes");
        }
    }
}

#[test]
fn mixed_version_event_reader_keeps_identity_and_container_schemas_strict() {
    let temp = tempfile::tempdir().expect("tempdir");
    let cases = [
        (
            "identity",
            concat!(
                r#"{"id":"event-bad-identity","work_item_id":{"future":"shape"},"kind":"update","updated_at":"2026-07-22T02:03:00Z"}"#,
                "\n"
            ),
        ),
        (
            "container",
            concat!(
                r#"{"id":"event-bad-container","work_item_id":"work-mixed-version","kind":"update","execution_container":{"branch":"work/mixed","future_container_field":true},"updated_at":"2026-07-22T02:04:00Z"}"#,
                "\n"
            ),
        ),
    ];

    for (label, body) in cases {
        let source = temp.path().join(format!("{label}-source.jsonl"));
        let destination = temp.path().join(format!("{label}-roundtrip.jsonl"));
        fs::write(&source, body).expect("write incompatible event");

        assert!(
            t820_roundtrip_work_event_log(&source, &destination).is_err(),
            "unknown {label} schema must fail closed instead of becoming opaque"
        );
        assert!(
            !destination.exists(),
            "unknown {label} schema must not partially write a destination log"
        );
    }
}

#[test]
fn mixed_version_event_log_keeps_known_projection_stable() {
    let temp = tempfile::tempdir().expect("tempdir");
    let events = temp.path().join("events.jsonl");
    let works = temp.path().join("works.json");
    let marker = temp.path().join("work-items-rebuild.json");
    fs::write(&events, T820_MIXED_EVENT_LOG.as_bytes()).expect("write mixed event log");
    let original = fs::read(&events).expect("snapshot mixed event log");

    assert_eq!(
        rebuild_work_items_from_events_paths(&works, &events, &marker)
            .expect("release A must safely read a mixed-version event log"),
        WorkItemsRebuildOutcome::Applied
    );

    let projection = load_workspace_work_items_from_path(&works)
        .expect("load rebuilt projection")
        .expect("rebuilt projection");
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-mixed-version")
        .expect("known Work");
    assert_eq!(item.title, "Known title");
    assert_eq!(
        item.summary.as_deref(),
        Some("Known update with a future field")
    );
    assert_eq!(item.status_category, WorkspaceStatusCategory::Active);
    assert_eq!(
        item.events
            .iter()
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>(),
        vec!["event-known-start", "event-known-additive"],
        "known event data is projected and an unknown kind remains opaque"
    );
    assert_eq!(
        fs::read(&events).expect("read preserved mixed event log"),
        original,
        "projection rebuild must never rewrite opaque event bytes"
    );
}

#[test]
fn tracked_event_rebuild_never_repairs_or_truncates_source_bytes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let known_event = r#"{"id":"event-byte-preserving","work_item_id":"work-byte-preserving","kind":"start","updated_at":"2026-07-22T02:00:00Z"}"#;

    let unterminated_events = temp.path().join("unterminated-events.jsonl");
    let unterminated_works = temp.path().join("unterminated-works.json");
    let unterminated_marker = temp.path().join("unterminated-marker.json");
    fs::write(&unterminated_events, known_event.as_bytes()).expect("write unterminated event");
    let unterminated_original = fs::read(&unterminated_events).expect("snapshot unterminated log");

    assert_eq!(
        rebuild_work_items_from_events_paths(
            &unterminated_works,
            &unterminated_events,
            &unterminated_marker,
        )
        .expect("a complete final JSON record does not require a newline"),
        WorkItemsRebuildOutcome::Applied
    );
    assert_eq!(
        fs::read(&unterminated_events).expect("read unterminated log"),
        unterminated_original,
        "a projection rebuild must not append a newline to tracked input"
    );

    let partial_events = temp.path().join("partial-events.jsonl");
    let partial_works = temp.path().join("partial-works.json");
    let partial_marker = temp.path().join("partial-marker.json");
    let partial_body = format!("{known_event}\n{{\"id\":\"partial-tail\"");
    fs::write(&partial_events, partial_body.as_bytes()).expect("write partial event log");
    let partial_original = fs::read(&partial_events).expect("snapshot partial log");

    assert!(
        rebuild_work_items_from_events_paths(&partial_works, &partial_events, &partial_marker)
            .is_err(),
        "a partial tracked record must fail without silently discarding evidence"
    );
    assert_eq!(
        fs::read(&partial_events).expect("read partial log"),
        partial_original,
        "a failed projection rebuild must preserve the partial tracked record byte-for-byte"
    );
    assert!(!partial_works.exists());
    assert!(!partial_marker.exists());
}

#[test]
fn release_a_typed_writer_cannot_construct_a_correction_event() {
    const {
        assert!(
            !WORK_EVENT_CORRECTION_WRITER_ENABLED,
            "release A must keep every production Correction writer disabled"
        );
    }
    assert!(
        serde_json::from_str::<WorkEventKind>(r#""correction""#).is_err(),
        "Correction must not become a release A WorkEventKind writer variant"
    );
    assert!(
        serde_json::from_str::<WorkEvent>(T820_MIXED_EVENT_LOG.lines().nth(2).unwrap()).is_err(),
        "the production typed writer must not accept opaque Correction JSON as a WorkEvent"
    );
}

#[test]
fn work_items_cache_never_caches_synthesized_fallback() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let current_path = tmp.path().join("current.json");
    let journal_path = tmp.path().join("journal.jsonl");
    let project_root = tmp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("repo dir");

    let mut cache = super::WorkItemsCache::new();
    let synthesized = cache
        .load_or_synthesize_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            &project_root,
        )
        .expect("synthesized load");
    assert!(synthesized.work_items.is_empty());

    // works.json appears afterwards: the next load must see it.
    let now = UtcTimestamp::now();
    let mut projection = super::WorkItemsProjection::empty(now);
    projection.apply_event(sample_work_event("work-1", now));
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works.json");
    let loaded = cache
        .load_or_synthesize_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            &project_root,
        )
        .expect("post-create load");
    assert_eq!(loaded.work_items.len(), 1);
}

#[test]
fn issue_3777_profiled_cache_refuses_retired_layout_before_first_projection() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let _home = ScopedHome::set(temp.path());
    let legacy = legacy_workspace_projection_path_for_repo_path(&repo);
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec(&WorkspaceProjection::default_for_project(&repo)).unwrap();
    std::fs::write(&legacy, &bytes).unwrap();
    let mut cache = WorkItemsCache::new();
    let error = cache.load_or_synthesize_shared(&repo).unwrap_err();
    assert!(error.to_string().contains("v9.106.0"), "{error}");
    assert!(!gwt_workspace_projection_path_for_repo_path(&repo).exists());
    assert!(!gwt_workspace_work_items_path_for_repo_path(&repo).exists());
    assert_eq!(std::fs::read(legacy).unwrap(), bytes);
}

#[test]
fn load_workspace_work_items_backfills_progress_summary_from_legacy_events() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let t1 = "2026-06-16T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t2 = "2026-06-16T11:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut projection = super::WorkItemsProjection::empty(t1);
    let mut start = super::WorkEvent::new(super::WorkEventKind::Start, "legacy-work", t1);
    start.title = Some("Project Tabs UX".to_string());
    start.intent = Some("Compared browser-tab and built-in tab switching UX.".to_string());
    projection.apply_event(start);
    let mut update = super::WorkEvent::new(super::WorkEventKind::Update, "legacy-work", t2);
    update.summary =
        Some("Implemented project switcher and quiet Agent completion notifications.".to_string());
    projection.apply_event(update);

    projection.work_items[0].progress_summary = None;
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save legacy works.json");

    let loaded = super::load_workspace_work_items_from_path(&work_items_path)
        .expect("load works.json")
        .expect("items");
    let progress = loaded.work_items[0]
        .progress_summary
        .as_deref()
        .expect("loader should backfill derived progress_summary");
    assert!(progress.contains("Compared browser-tab"), "{progress}");
    assert!(
        progress.contains("Implemented project switcher"),
        "{progress}"
    );
}

#[test]
fn load_workspace_work_items_preserves_saved_progress_summary() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let now = "2026-06-16T10:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut projection = super::WorkItemsProjection::empty(now);
    let mut event = super::WorkEvent::new(super::WorkEventKind::Start, "saved-work", now);
    event.title = Some("Saved progress".to_string());
    event.intent = Some("Short latest focus".to_string());
    projection.apply_event(event);
    projection.work_items[0].progress_summary =
        Some("Human-written cumulative progress must stay intact.".to_string());
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works.json");

    let loaded = super::load_workspace_work_items_from_path(&work_items_path)
        .expect("load works.json")
        .expect("items");
    assert_eq!(
        loaded.work_items[0].progress_summary.as_deref(),
        Some("Human-written cumulative progress must stay intact.")
    );
}

fn sample_work_event(work_id: &str, updated_at: UtcTimestamp) -> super::WorkEvent {
    let mut event = super::WorkEvent::new(super::WorkEventKind::Start, work_id, updated_at);
    event.status_category = Some(super::WorkspaceStatusCategory::Active);
    event.title = Some(format!("title {work_id}"));
    event
}
#[test]
fn workspace_update_persists_current_summary_and_journal_entry() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let current_path = temp.path().join("project-state/current.json");
    let journal_path = temp.path().join("project-state/journal.jsonl");

    let entry = update_workspace_projection_with_journal_paths(
        &current_path,
        &journal_path,
        &project_root,
        WorkspaceProjectionUpdate {
            title: Some("Fix Active Work lifecycle".to_string()),
            status_category: Some(WorkspaceStatusCategory::Active),
            status_text: Some("Implementing lifecycle cleanup".to_string()),
            owner: Some("SPEC-2359".to_string()),
            next_action: Some("Run focused regression tests".to_string()),
            summary: Some("Workspace state is now the source for Active Work.".to_string()),
            progress_summary: None,
            agent_session_id: Some("session-1".to_string()),
            agent_current_focus: Some("Writing RED tests".to_string()),
            agent_title_summary: None,
        },
    )
    .expect("update workspace projection");

    let projection = load_workspace_projection_from_path(&current_path)
        .expect("load projection")
        .expect("projection");
    assert_eq!(projection.title, "Fix Active Work lifecycle");
    assert_eq!(projection.status_category, WorkspaceStatusCategory::Active);
    assert_eq!(projection.status_text, "Implementing lifecycle cleanup");
    assert_eq!(
        projection.summary.as_deref(),
        Some("Workspace state is now the source for Active Work.")
    );
    assert_eq!(
        projection.next_action.as_deref(),
        Some("Run focused regression tests")
    );

    let lines = std::fs::read_to_string(&journal_path).expect("journal");
    let entries = lines.lines().collect::<Vec<_>>();
    assert_eq!(entries.len(), 1);
    let journal: WorkspaceJournalEntry = serde_json::from_str(entries[0]).expect("journal entry");
    assert_eq!(journal.id, entry.id);
    assert_eq!(journal.owner.as_deref(), Some("SPEC-2359"));
    assert_eq!(
        journal.summary.as_deref(),
        Some("Workspace state is now the source for Active Work.")
    );
    assert_eq!(journal.agent_session_id.as_deref(), Some("session-1"));
    assert_eq!(
        journal.agent_current_focus.as_deref(),
        Some("Writing RED tests")
    );
}

#[test]
fn workspace_journal_event_targets_agent_branch_work_item() {
    let project_root = std::path::PathBuf::from("/repo/workspace-home");
    let worktree = std::path::PathBuf::from("/repo/workspace-home/work/20260617-0255");
    let updated_at = "2026-06-17T05:30:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = canonical_work_id(&project_root, Some("develop"), None).unwrap();
    projection.title = "Canonical root work".to_string();
    projection.git_details = Some(GitDetails {
        branch: Some("develop".to_string()),
        worktree_path: Some(project_root.join("develop")),
        base_branch: Some("origin/develop".to_string()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
        pr_created_at: None,
        created_by_start_work: false,
        created_at: updated_at,
    });
    projection.agents.push(WorkspaceAgentSummary {
        session_id: "session-current".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(worktree.clone()),
        branch: Some("work/20260617-0255".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at,
    });
    let entry = WorkspaceJournalEntry {
        id: "journal-current".to_string(),
        project_root: project_root.clone(),
        title: None,
        status_category: Some(WorkspaceStatusCategory::Active),
        status_text: None,
        owner: Some("SPEC-2359".to_string()),
        next_action: None,
        summary: None,
        progress_summary: None,
        agent_session_id: Some("session-current".to_string()),
        agent_current_focus: Some("修正中".to_string()),
        agent_title_summary: Some("Workspace detail content".to_string()),
        updated_at,
    };

    let event = super::workspace_work_event_from_journal_entry(&projection, &entry);

    let expected_id = canonical_work_id(&project_root, Some("work/20260617-0255"), None).unwrap();
    assert_eq!(
        event.work_item_id, expected_id,
        "session-authored workspace.update must land on the session branch Work"
    );
    let container = event.execution_container.expect("execution container");
    assert_eq!(container.branch.as_deref(), Some("work/20260617-0255"));
    assert_eq!(container.worktree_path.as_deref(), Some(worktree.as_path()));
}

#[test]
fn workspace_journal_event_targets_explicitly_assigned_work_item() {
    let project_root = std::path::PathBuf::from("/repo/workspace-home");
    let worktree = std::path::PathBuf::from("/repo/workspace-home/work/20260617-0255");
    let updated_at = "2026-07-15T05:30:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = canonical_work_id(&project_root, Some("develop"), None).unwrap();
    projection.agents.push(WorkspaceAgentSummary {
        session_id: "session-current".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(worktree.clone()),
        branch: Some("work/20260617-0255".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: Some("work-existing-joined".to_string()),
        updated_at,
    });
    let entry = WorkspaceJournalEntry {
        id: "journal-assigned".to_string(),
        project_root: project_root.clone(),
        title: None,
        status_category: Some(WorkspaceStatusCategory::Active),
        status_text: None,
        owner: Some("SPEC-2359".to_string()),
        next_action: None,
        summary: None,
        progress_summary: None,
        agent_session_id: Some("session-current".to_string()),
        agent_current_focus: Some("joined work update".to_string()),
        agent_title_summary: Some("Joined Work".to_string()),
        updated_at,
    };

    let event = super::workspace_work_event_from_journal_entry(&projection, &entry);

    assert_eq!(
        event.work_item_id, "work-existing-joined",
        "an explicit Session assignment must win over branch-derived identity"
    );
    assert_eq!(
        event
            .execution_container
            .as_ref()
            .and_then(|container| container.branch.as_deref()),
        Some("work/20260617-0255")
    );
}

#[test]
fn workspace_journal_event_keeps_latest_duplicate_assignment_after_update() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let journal = temp.path().join("state/journal.jsonl");
    let works = temp.path().join("state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let old_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let current_at = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(&root);
    let mut stale = assigned_agent("session-duplicate", "codex", "work-stale");
    stale.affiliation_status = WorkspaceAgentAffiliationStatus::Unassigned;
    stale.workspace_id = None;
    stale.branch = Some("feature/stale".to_string());
    stale.updated_at = old_at;
    let mut assigned = assigned_agent("session-duplicate", "codex", "work-current");
    assigned.branch = Some("feature/current".to_string());
    assigned.updated_at = current_at;
    projection.agents = vec![stale, assigned];
    projection.title = "Another Work".to_string();
    projection.progress_summary = Some("what another Work came to".to_string());
    projection.owner = Some("#1".to_string());
    projection.status_category = WorkspaceStatusCategory::Done;
    save_workspace_projection_to_path(&current, &projection).unwrap();

    update_workspace_projection_with_journal_paths_at(
        &current,
        &journal,
        &root,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-duplicate".to_string()),
            agent_current_focus: Some("latest update".to_string()),
            agent_title_summary: None,
        },
        current_at + time::Duration::hours(1),
    )
    .unwrap();
    let projection = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    let entry = load_recent_workspace_journal_entries_from_path(&journal, 1)
        .unwrap()
        .pop()
        .unwrap();
    let event = workspace_work_event_from_journal_entry_for_root(&projection, &entry, &root);
    assert_eq!(event.work_item_id, "work-current");
    assert_eq!(
        (event.title, event.progress_summary, event.owner),
        (None, None, None),
        "the words of the Work that the projection stands on are not its own"
    );
    assert_ne!(event.status_category, Some(WorkspaceStatusCategory::Done));
    assert_eq!(
        workspace_assignment_for_session(&projection, "session-duplicate"),
        WorkspaceSessionAssignment::Assigned("work-current".to_string())
    );
    assert!(!works.exists());
    assert!(!events.exists());
}

#[test]
fn workspace_state_transaction_does_not_publish_current_when_event_append_fails() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("state/works.json");
    let events = temp.path().join("events-is-a-directory");
    let root = temp.path().join("repo");
    std::fs::create_dir_all(&events).unwrap();
    let now = "2026-07-15T11:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-failed-transaction".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(root.clone()),
        branch: Some("feature/failed-transaction".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).unwrap();

    let result =
        transact_workspace_state_at(&current, &works, &events, &root, |projection, _, _| {
            projection.assign_agent(
                "session-failed-transaction",
                "work-failed-transaction",
                None,
                None,
                now,
            );
            let mut event = WorkEvent::new(WorkEventKind::Start, "work-failed-transaction", now);
            event.agent_session_id = Some("session-failed-transaction".to_string());
            Ok(((), vec![event]))
        });
    assert!(result.is_err());

    let saved = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(
        workspace_assignment_for_session(&saved, "session-failed-transaction"),
        WorkspaceSessionAssignment::Unassigned,
        "a failed event append must not publish assignment-only current state"
    );
    assert!(!works.exists());
}

#[test]
fn workspace_state_transaction_for_work_event_root_preserves_canonical_state_and_migrates_events() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let (project_state_root, work_event_root) =
        init_test_workspace_home_with_linked_worktree(temp.path());
    let now = "2026-08-01T03:00:00Z".parse::<UtcTimestamp>().unwrap();

    let canonical_current = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let saved_current = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let mut current = WorkspaceProjection::default_for_project(&project_state_root);
    current.title = "Single-root current".to_string();
    save_workspace_projection_to_path(&saved_current, &current).expect("canonical current");

    let repo_global_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let saved_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let linked_worktree_works = gwt_workspace_work_items_path_for_repo_path(&work_event_root);
    let mut work_items = WorkItemsProjection::empty(now);
    let mut start = WorkEvent::new(WorkEventKind::Start, "work-legacy-split", now);
    start.id = "event-legacy-split".to_string();
    start.title = Some("Legacy split-root Work".to_string());
    work_items.apply_event(start.clone());
    save_workspace_work_items_projection_to_path(&saved_works, &work_items)
        .expect("canonical WorkItems");

    let single_root_events = gwt_repo_local_work_events_path(&project_state_root);
    append_workspace_work_event_to_path(&single_root_events, &start)
        .expect("single-root event log");
    let split_root_events = gwt_repo_local_work_events_path(&work_event_root);
    assert_eq!(
        repo_global_works, linked_worktree_works,
        "#3466: a layout root and its linked worktree resolve to one project store"
    );
    assert_ne!(single_root_events, split_root_events);
    assert!(canonical_current.exists());
    assert!(repo_global_works.exists());
    assert!(!split_root_events.exists());

    transact_workspace_state_for_work_event_root(
        &project_state_root,
        &work_event_root,
        |projection, existing, persisted| {
            assert_eq!(projection.title, "Single-root current");
            assert!(persisted);
            assert!(existing
                .work_items
                .iter()
                .any(|item| item.id == "work-legacy-split"));
            Ok(((), Vec::new()))
        },
    )
    .expect("migration-aware split-root transaction");

    assert!(load_workspace_work_items_from_path(&repo_global_works)
        .unwrap()
        .unwrap()
        .work_items
        .iter()
        .any(|item| item.id == "work-legacy-split"));
    assert_eq!(
        load_workspace_projection_from_path(&canonical_current)
            .unwrap()
            .unwrap()
            .title,
        "Single-root current"
    );
    assert_eq!(
        materialized_work_items_sots(),
        vec![repo_global_works.clone()],
        "a real linked worktree must not acquire a second WorkItems SOT"
    );
    assert!(std::fs::read_to_string(&split_root_events)
        .expect("tracked migrated events")
        .contains("event-legacy-split"));
    assert!(
        !work_event_root.join(".gitattributes").exists(),
        "production migration must not install a merge driver"
    );
}

#[cfg(unix)]
#[test]
fn split_root_materialization_validates_managed_store_path_before_all_migrations() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let now = "2026-08-12T06:00:00Z".parse::<UtcTimestamp>().unwrap();

    for managed_parent in [".gwt", ".gwt/work"] {
        let case = managed_parent.replace('/', "-");
        let project_state_root = temp.path().join(format!("project-state-{case}"));
        let work_event_root = temp.path().join(format!("work-event-{case}"));
        std::fs::create_dir_all(&project_state_root).expect("project state root");
        std::fs::create_dir_all(&work_event_root).expect("work event root");

        let saved_current = gwt_workspace_projection_path_for_repo_path(&project_state_root);
        let mut projection = WorkspaceProjection::default_for_project(&project_state_root);
        projection.title = format!("Legacy current {case}");
        save_workspace_projection_to_path(&saved_current, &projection).expect("canonical current");
        let saved_current_before = std::fs::read(&saved_current).expect("canonical current bytes");

        let saved_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
        let mut work_items = WorkItemsProjection::empty(now);
        work_items.apply_event(start_event(&format!("work-legacy-{case}"), now));
        save_workspace_work_items_projection_to_path(&saved_works, &work_items)
            .expect("canonical WorkItems");
        let saved_works_before = std::fs::read(&saved_works).expect("canonical WorkItems bytes");

        let home_events = gwt_workspace_work_events_path_for_repo_path(&work_event_root);
        append_workspace_work_event_to_path(
            &home_events,
            &start_event(&format!("work-home-event-{case}"), now),
        )
        .expect("home legacy events");
        let home_events_before = std::fs::read(&home_events).expect("home event bytes");

        let canonical_current = gwt_workspace_projection_path_for_repo_path(&project_state_root);
        let canonical_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
        let repo_legacy = gwt_repo_local_work_events_path(&work_event_root);
        assert!(canonical_current.exists());
        assert!(canonical_works.exists());
        assert!(!repo_legacy.exists(), "cold repo legacy events");

        let external = temp.path().join(format!("external-split-{case}"));
        std::fs::create_dir_all(&external).expect("external target");
        let link = work_event_root.join(managed_parent);
        std::fs::create_dir_all(link.parent().expect("managed parent"))
            .expect("managed parent directory");
        std::os::unix::fs::symlink(&external, &link).expect("managed parent symlink");

        transact_workspace_state_for_work_event_root(
            &project_state_root,
            &work_event_root,
            |_, _, _| Ok(((), vec![start_event(&format!("work-new-{case}"), now)])),
        )
        .expect_err("split-root materialization must reject the managed parent");

        assert!(canonical_current.exists());
        assert!(canonical_works.exists());
        assert!(!repo_legacy.exists(), "events must not migrate");
        assert_eq!(
            std::fs::read_dir(&external).unwrap().count(),
            0,
            "no external mutation through {managed_parent}"
        );
        assert_eq!(std::fs::read(&saved_current).unwrap(), saved_current_before);
        assert_eq!(std::fs::read(&saved_works).unwrap(), saved_works_before);
        assert_eq!(std::fs::read(&home_events).unwrap(), home_events_before);
    }
}

#[test]
fn workspace_state_transaction_for_work_event_root_recovers_v1_single_root_marker() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let (project_state_root, work_event_root) =
        init_test_workspace_home_with_linked_worktree(temp.path());
    let now = "2026-08-01T03:30:00Z".parse::<UtcTimestamp>().unwrap();

    let current_path = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let repo_global_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    assert_eq!(
        repo_global_works,
        gwt_workspace_work_items_path_for_repo_path(&work_event_root),
        "#3466: a layout root and its linked worktree resolve to one project store"
    );
    let single_root_events = gwt_repo_local_work_events_path(&project_state_root);
    let split_root_events = gwt_repo_local_work_events_path(&work_event_root);
    let marker_path = pending_workspace_state_transaction_path(&current_path);

    let mut projection = WorkspaceProjection::default_for_project(&project_state_root);
    projection.title = "Recovered v1 current".to_string();
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-v1-recovery", now);
    event.id = "event-v1-recovery".to_string();
    event.title = Some("Recover the v1 transaction".to_string());
    let mut work_items = WorkItemsProjection::empty(now);
    work_items.apply_event(event.clone());
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 1,
        transaction_id: None,
        current_path: current_path.clone(),
        work_items_path: repo_global_works.clone(),
        current_precondition: None,
        work_items_precondition: None,
        projection,
        work_items: Some(work_items),
        events_path: Some(single_root_events),
        events: vec![event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    std::fs::create_dir_all(marker_path.parent().expect("marker parent")).expect("marker parent");
    std::fs::write(
        &marker_path,
        serde_json::to_vec_pretty(&transaction).expect("serialize v1 transaction"),
    )
    .expect("write v1 marker");

    transact_workspace_state_for_work_event_root(
        &project_state_root,
        &work_event_root,
        |projection, existing, persisted| {
            assert_eq!(projection.title, "Recovered v1 current");
            assert!(persisted);
            assert!(existing
                .work_items
                .iter()
                .any(|item| item.id == "work-v1-recovery"));
            Ok(((), Vec::new()))
        },
    )
    .expect("recover and migrate v1 single-root transaction");

    assert!(!marker_path.exists());
    assert!(load_workspace_work_items_from_path(&repo_global_works)
        .unwrap()
        .unwrap()
        .work_items
        .iter()
        .any(|item| item.id == "work-v1-recovery"));
    assert_eq!(
        materialized_work_items_sots(),
        vec![repo_global_works.clone()],
        "v1 recovery must not materialize a worktree-specific WorkItems shadow"
    );
    assert!(std::fs::read_to_string(split_root_events)
        .expect("split-root recovered events")
        .contains("event-v1-recovery"));
}

#[test]
fn split_root_recovery_without_pending_transaction_leaves_worktree_read_only() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let (project_state_root, work_event_root) =
        init_test_workspace_home_with_linked_worktree(temp.path());
    let now = "2026-08-01T03:45:00Z".parse::<UtcTimestamp>().unwrap();

    let legacy_events = gwt_workspace_work_events_path_for_repo_path(&project_state_root);
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-no-pending-recovery", now);
    event.id = "event-no-pending-recovery".to_string();
    append_workspace_work_event_to_path(&legacy_events, &event).expect("legacy event source");
    let legacy_bytes = std::fs::read(&legacy_events).expect("legacy event bytes");
    let tracked_events = gwt_repo_local_work_events_path(&work_event_root);
    let attributes = work_event_root.join(".gitattributes");
    assert!(!tracked_events.exists());
    assert!(!attributes.exists());

    recover_pending_workspace_state_transaction_for_work_event_root(
        &project_state_root,
        &work_event_root,
    )
    .expect("no pending transaction is a read-only no-op");

    assert_eq!(
        std::fs::read(&legacy_events).expect("legacy source remains immutable"),
        legacy_bytes
    );
    assert!(
        !tracked_events.exists(),
        "recovery without a transaction must not migrate tracked events"
    );
    assert!(
        !attributes.exists(),
        "recovery without a transaction must not dirty the checkout"
    );
}

#[test]
fn split_root_recovery_with_pending_transaction_migrates_recovered_events() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let (project_state_root, work_event_root) =
        init_test_workspace_home_with_linked_worktree(temp.path());
    let now = "2026-08-01T04:00:00Z".parse::<UtcTimestamp>().unwrap();

    let current_path = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let repo_global_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let single_root_events = gwt_repo_local_work_events_path(&project_state_root);
    let tracked_events = gwt_repo_local_work_events_path(&work_event_root);
    let mut projection = WorkspaceProjection::default_for_project(&project_state_root);
    projection.title = "Recovered split-root pending state".to_string();
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-pending-split-recovery", now);
    event.id = "event-pending-split-recovery".to_string();
    let mut work_items = WorkItemsProjection::empty(now);
    work_items.apply_event(event.clone());
    let pending = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 1,
        transaction_id: None,
        current_path: current_path.clone(),
        work_items_path: repo_global_works.clone(),
        current_precondition: None,
        work_items_precondition: None,
        projection,
        work_items: Some(work_items),
        events_path: Some(single_root_events),
        events: vec![event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    write_pending_transaction_markers(&pending);

    recover_pending_workspace_state_transaction_for_work_event_root(
        &project_state_root,
        &work_event_root,
    )
    .expect("recover and migrate pending split-root transaction");

    assert_eq!(
        load_workspace_projection_from_path(&current_path)
            .unwrap()
            .unwrap()
            .title,
        "Recovered split-root pending state"
    );
    assert!(load_workspace_work_items_from_path(&repo_global_works)
        .unwrap()
        .unwrap()
        .work_items
        .iter()
        .any(|item| item.id == "work-pending-split-recovery"));
    assert!(std::fs::read_to_string(&tracked_events)
        .expect("tracked recovered events")
        .contains("event-pending-split-recovery"));
    assert!(pending_workspace_state_transaction_paths(&pending)
        .iter()
        .all(|path| !path.exists()));
}

#[test]
fn split_root_transaction_rejects_incompatible_canonical_current_without_materializing() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let project_state_root = temp.path().join("workspace-home");
    let work_event_root = project_state_root.join("work").join("issue-3412");
    std::fs::create_dir_all(&work_event_root).expect("work event root");
    let saved_current = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let canonical_current = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let repo_global_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let split_root_works = gwt_workspace_work_items_path_for_repo_path(&work_event_root);
    let incompatible = br#"{"id":42,"project_root":false}"#.to_vec();
    std::fs::create_dir_all(saved_current.parent().expect("canonical current parent"))
        .expect("canonical current parent");
    std::fs::write(&saved_current, &incompatible).expect("write incompatible canonical current");

    let error = transact_workspace_state_for_work_event_root(
        &project_state_root,
        &work_event_root,
        |_, _, _| Ok(((), Vec::new())),
    )
    .expect_err("incompatible canonical current must fail closed");

    assert!(matches!(error, GwtError::WorkspaceStateLoad(_)));
    assert_eq!(
        std::fs::read(&saved_current).expect("canonical current after refusal"),
        incompatible
    );
    assert!(canonical_current.exists());
    assert!(!repo_global_works.exists());
    assert!(!split_root_works.exists());
    assert!(!gwt_repo_local_work_events_path(&work_event_root).exists());
}

#[test]
fn split_root_transaction_rejects_incompatible_canonical_work_items_without_materializing() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let project_state_root = temp.path().join("workspace-home");
    let work_event_root = project_state_root.join("work").join("issue-3412");
    std::fs::create_dir_all(&work_event_root).expect("work event root");
    let saved_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let repo_global_works = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let split_root_works = gwt_workspace_work_items_path_for_repo_path(&work_event_root);
    let incompatible = br#"{"updated_at":false,"work_items":[]}"#.to_vec();
    std::fs::create_dir_all(saved_works.parent().expect("legacy works parent"))
        .expect("legacy works parent");
    std::fs::write(&saved_works, &incompatible).expect("write incompatible canonical WorkItems");

    let error = transact_workspace_state_for_work_event_root(
        &project_state_root,
        &work_event_root,
        |_, _, _| Ok(((), Vec::new())),
    )
    .expect_err("incompatible canonical WorkItems must fail closed");

    assert!(matches!(error, GwtError::WorkspaceStateLoad(_)));
    assert_eq!(
        std::fs::read(&saved_works).expect("canonical WorkItems after refusal"),
        incompatible
    );
    assert!(repo_global_works.exists());
    assert!(!split_root_works.exists());
    assert!(!gwt_workspace_projection_path_for_repo_path(&project_state_root).exists());
    assert!(!gwt_repo_local_work_events_path(&work_event_root).exists());
}

#[test]
fn external_workspace_operation_lock_uses_portable_contention_detection() {
    assert!(
        crate::operation_deadline::is_lock_contended(&fs2::lock_contended_error()),
        "operation lock contention must recognize fs2's platform-specific error"
    );
    assert!(!crate::operation_deadline::is_lock_contended(
        &std::io::Error::new(std::io::ErrorKind::PermissionDenied, "not contention")
    ));
}

#[test]
fn workspace_state_transaction_commit_refusal_blocks_until_explicit_rejection() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    assert_eq!(
        external_workspace_operation_directory(),
        home_root
            .join(".gwt")
            .join(WORKSPACE_STATE_TRANSACTION_RECEIPT_DIR),
        "external commit receipts must stay inside the test GWT_HOME"
    );
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-25T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-commit-refused".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(root.clone()),
        branch: Some("work/commit-refused".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");
    let current_before = fs::read(&current).expect("read initial current");
    let commit_called = std::cell::Cell::new(0_u8);

    let result = transact_workspace_state_at_with_commit(
        &current,
        &works,
        &events,
        &root,
        "continue-operation-refused",
        |projection, _, _| {
            assert!(projection.assign_agent(
                "session-commit-refused",
                "work-commit-refused",
                None,
                None,
                now,
            ));
            let mut event = WorkEvent::new(WorkEventKind::Resume, "work-commit-refused", now);
            event.agent_session_id = Some("session-commit-refused".to_string());
            event.status_category = Some(WorkspaceStatusCategory::Active);
            Ok(((), vec![event]))
        },
        || {
            commit_called.set(commit_called.get() + 1);
            assert_eq!(
                fs::read(&current).expect("read current during commit"),
                current_before,
                "the staged Work projection must not be visible before the external CAS"
            );
            assert!(!works.exists());
            assert!(!events.exists());
            Err(GwtError::Other("generation CAS refused".to_string()))
        },
    );

    assert!(result.is_err(), "the external CAS refusal must propagate");
    assert_eq!(commit_called.get(), 1, "the external CAS runs exactly once");
    assert_eq!(
        fs::read(&current).expect("read current after refusal"),
        current_before
    );
    assert!(!works.exists());
    assert!(!events.exists());
    assert!(
        pending_workspace_state_transaction_path(&current).exists()
            || pending_workspace_state_transaction_path_for_work_items(&works).exists(),
        "an ambiguous external error must retain a discoverable Prepared marker"
    );

    let blocked = transact_workspace_state_at(&current, &works, &events, &root, |_, _, _| {
        Ok(((), Vec::new()))
    });
    assert!(
        blocked.is_err(),
        "ordinary writers must fail closed while external commit state is unresolved"
    );
    let error = blocked.unwrap_err().to_string();
    assert!(error.contains("unresolved"), "{error}");
    assert!(error.contains("execution.release_prepared"), "{error}");
    let pending =
        find_pending_workspace_state_transaction(&[pending_workspace_state_transaction_path(
            &current,
        )])
        .unwrap()
        .unwrap();
    assert!(
        error.contains(pending.transaction_id.as_deref().unwrap()),
        "{error}"
    );
    assert!(!error.contains("in flight"), "{error}");
    assert_eq!(
        fs::read(&current).expect("read current while blocked"),
        current_before
    );

    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "continue-operation-refused",
            ExternalWorkspaceCommitDecision::Reject,
        )
        .expect("discard definitely rejected external transaction"),
        ExternalWorkspaceCommitResolution::Rejected
    );
    assert!(!pending_workspace_state_transaction_path(&current).exists());
    assert!(!pending_workspace_state_transaction_path_for_work_items(&works).exists());
    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "continue-operation-refused",
            ExternalWorkspaceCommitDecision::Reject,
        )
        .expect("matching terminal receipt is idempotent"),
        ExternalWorkspaceCommitResolution::Rejected
    );
    assert!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "continue-operation-refused",
            ExternalWorkspaceCommitDecision::Commit,
        )
        .is_err(),
        "an opposite decision must conflict with the durable Rejected receipt"
    );
}

#[test]
fn workspace_state_transaction_reject_reports_busy_during_in_flight_external_commit() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-25T10:15:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-in-flight-commit".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(root.clone()),
        branch: Some("work/in-flight-commit".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    let mut other_session = initial.agents[0].clone();
    other_session.session_id = "session-waiting-writer".to_string();
    initial.agents.push(other_session);
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");

    let (commit_entered_tx, commit_entered_rx) = std::sync::mpsc::channel();
    let (release_commit_tx, release_commit_rx) = std::sync::mpsc::channel();
    let transaction_current = current.clone();
    let transaction_works = works.clone();
    let transaction_events = events.clone();
    let transaction_root = root.clone();
    let transaction_home_root = home_root.clone();
    let transaction = std::thread::spawn(move || {
        let _home = ScopedHome::set(&transaction_home_root);
        transact_workspace_state_at_with_commit(
            &transaction_current,
            &transaction_works,
            &transaction_events,
            &transaction_root,
            "continue-operation-in-flight",
            |projection, _, _| {
                assert!(projection.assign_agent(
                    "session-in-flight-commit",
                    "work-in-flight-commit",
                    None,
                    None,
                    now,
                ));
                let mut event = WorkEvent::new(WorkEventKind::Resume, "work-in-flight-commit", now);
                event.agent_session_id = Some("session-in-flight-commit".to_string());
                event.status_category = Some(WorkspaceStatusCategory::Active);
                Ok(((), vec![event]))
            },
            || {
                commit_entered_tx
                    .send(())
                    .expect("signal external commit entry");
                release_commit_rx
                    .recv()
                    .expect("wait until concurrent resolver is blocked");
                Ok(())
            },
        )
    });
    commit_entered_rx
        .recv()
        .expect("external commit must start");

    let retry_update = || {
        transact_workspace_state_at(&current, &works, &events, &root, |projection, _, _| {
            let agent = projection
                .agents
                .iter_mut()
                .find(|agent| agent.session_id == "session-waiting-writer")
                .expect("same waiting Session");
            agent.current_focus = Some("retried update".to_string());
            Ok(((), Vec::new()))
        })
    };
    let in_flight_result = retry_update();

    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "continue-operation-in-flight",
            ExternalWorkspaceCommitDecision::Reject,
        )
        .expect("in-flight resolution must be non-blocking"),
        ExternalWorkspaceCommitResolution::Busy,
        "an inverse owner→operation-lock path must release its owner lease and retry"
    );
    assert!(
        pending_workspace_state_transaction_path(&current).exists()
            || pending_workspace_state_transaction_path_for_work_items(&works).exists(),
        "Busy must not mutate the discoverable Prepared transaction"
    );
    release_commit_tx.send(()).expect("release external commit");
    transaction
        .join()
        .expect("join transaction")
        .expect("external commit and Work publication succeed");
    let error = in_flight_result.expect_err("writer must wait");
    assert!(
        matches!(&error, GwtError::WorkspaceOperationInFlight { operation_id }
        if operation_id == "continue-operation-in-flight")
    );
    let error = error.to_string();
    assert!(error.contains("continue-operation-in-flight"), "{error}");
    assert!(error.contains("in flight"), "{error}");
    assert!(
        error.contains("wait") && error.contains("retry in 5 seconds"),
        "{error}"
    );
    assert!(!error.contains("unresolved"), "{error}");
    retry_update().expect("same Session update succeeds after external commit completes");
    assert!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "continue-operation-in-flight",
            ExternalWorkspaceCommitDecision::Reject,
        )
        .is_err(),
        "the durable Committed receipt must reject an opposite terminal decision"
    );

    let saved = load_workspace_projection_from_path(&current)
        .expect("load current")
        .expect("current exists");
    assert_eq!(
        saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-waiting-writer")
            .unwrap()
            .current_focus
            .as_deref(),
        Some("retried update")
    );
    assert_eq!(
        workspace_assignment_for_session(&saved, "session-in-flight-commit"),
        WorkspaceSessionAssignment::Assigned("work-in-flight-commit".to_string())
    );
}

#[test]
fn workspace_state_transaction_resolver_rejects_a_cross_pair_operation_match() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("state/current.json");
    let actual_works = temp.path().join("actual/works.json");
    let wrong_works = temp.path().join("wrong/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let initial = WorkspaceProjection::default_for_project(&root);
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");

    let (commit_entered_tx, commit_entered_rx) = std::sync::mpsc::channel();
    let (release_commit_tx, release_commit_rx) = std::sync::mpsc::channel();
    let transaction_current = current.clone();
    let transaction_works = actual_works.clone();
    let transaction_events = events.clone();
    let transaction_root = root.clone();
    let transaction_home_root = home_root.clone();
    let transaction = std::thread::spawn(move || {
        let _home = ScopedHome::set(&transaction_home_root);
        transact_workspace_state_at_with_commit(
            &transaction_current,
            &transaction_works,
            &transaction_events,
            &transaction_root,
            "continue-operation-cross-pair",
            |projection, _, _| {
                projection.title = "cross-pair transaction".to_string();
                Ok(((), Vec::new()))
            },
            || {
                commit_entered_tx
                    .send(())
                    .expect("signal external commit entry");
                release_commit_rx
                    .recv()
                    .expect("wait for mismatched resolver");
                Ok(())
            },
        )
    });
    commit_entered_rx
        .recv()
        .expect("external commit must start");

    let mismatched = resolve_workspace_state_external_commit_at(
        &current,
        &wrong_works,
        "continue-operation-cross-pair",
        ExternalWorkspaceCommitDecision::Reject,
    );
    assert!(
        matches!(
            mismatched,
            Err(GwtError::ExternalWorkspacePathPairMismatch { operation_id })
                if operation_id == "continue-operation-cross-pair"
        ),
        "sharing one path and operation id must return the typed path-pair mismatch"
    );
    assert!(
        pending_workspace_state_transaction_path(&current).exists()
            || pending_workspace_state_transaction_path_for_work_items(&actual_works).exists(),
        "a mismatched resolver must not remove the real transaction"
    );

    release_commit_tx.send(()).expect("release external commit");
    transaction
        .join()
        .expect("join transaction")
        .expect("real path pair still commits");
    assert_eq!(
        load_workspace_projection_from_path(&current)
            .expect("load current")
            .expect("current exists")
            .title,
        "cross-pair transaction"
    );
}

#[test]
fn workspace_state_transaction_never_reports_success_after_staged_markers_disappear() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let initial = WorkspaceProjection::default_for_project(&root);
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");
    let current_before = fs::read(&current).expect("read initial current");

    let result = transact_workspace_state_at_with_commit(
        &current,
        &works,
        &events,
        &root,
        "continue-operation-lost-stage",
        |projection, _, _| {
            projection.title = "must remain staged".to_string();
            Ok(((), Vec::new()))
        },
        || {
            for marker in [
                pending_workspace_state_transaction_path(&current),
                pending_workspace_state_transaction_path_for_work_items(&works),
            ] {
                match fs::remove_file(marker) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => panic!("remove local staged marker: {error}"),
                }
            }
            let coordinator_dir =
                crate::paths::gwt_home().join(WORKSPACE_STATE_TRANSACTION_COORDINATOR_DIR);
            for entry in fs::read_dir(coordinator_dir).expect("read coordinator directory") {
                let path = entry.expect("coordinator entry").path();
                if path.extension().and_then(|value| value.to_str()) == Some("json") {
                    fs::remove_file(path).expect("remove global staged marker");
                }
            }
            Ok(())
        },
    );

    assert!(
        result.is_err(),
        "Missing staged evidence must never be promoted to UI success"
    );
    assert_eq!(fs::read(&current).expect("read current"), current_before);
    assert!(!works.exists());
    assert!(!events.exists());
}

#[test]
fn workspace_state_transaction_recovers_publish_failure_after_commit_without_recommitting() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("events-is-a-directory");
    let root = temp.path().join("repo");
    fs::create_dir_all(&events).expect("create failing events directory");
    let now = "2026-07-25T10:30:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-post-commit-recovery".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(root.clone()),
        branch: Some("work/post-commit-recovery".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");
    let commit_called = std::cell::Cell::new(0_u8);
    let event_id = "event-post-commit-recovery";

    let result = transact_workspace_state_at_with_commit(
        &current,
        &works,
        &events,
        &root,
        "continue-operation-publish-recovery",
        |projection, _, _| {
            assert!(projection.assign_agent(
                "session-post-commit-recovery",
                "work-post-commit-recovery",
                None,
                None,
                now,
            ));
            let mut event = WorkEvent::new(WorkEventKind::Resume, "work-post-commit-recovery", now);
            event.id = event_id.to_string();
            event.agent_session_id = Some("session-post-commit-recovery".to_string());
            event.status_category = Some(WorkspaceStatusCategory::Active);
            Ok(((), vec![event]))
        },
        || {
            commit_called.set(commit_called.get() + 1);
            Ok(())
        },
    );
    assert!(
        result.is_err(),
        "the first publish must fail after the external commit"
    );
    assert_eq!(commit_called.get(), 1);
    assert!(
        pending_workspace_state_transaction_path(&current).exists()
            || pending_workspace_state_transaction_path_for_work_items(&works).exists(),
        "a committed transaction must leave a recovery marker on publish failure"
    );

    fs::remove_file(external_workspace_commit_receipt_path(
        &current,
        &works,
        "continue-operation-publish-recovery",
    ))
    .expect("simulate a legacy committed marker whose receipt was lost");
    fs::remove_dir(&events).expect("remove failing events directory");
    let retry_update_called = std::cell::Cell::new(false);
    let retry_commit_called = std::cell::Cell::new(false);
    let retry = transact_workspace_state_at_with_commit(
        &current,
        &works,
        &events,
        &root,
        "continue-operation-publish-recovery",
        |_, _, _| {
            retry_update_called.set(true);
            Ok(((), Vec::new()))
        },
        || {
            retry_commit_called.set(true);
            Ok(())
        },
    );
    assert!(
        retry.is_err(),
        "recovery-created terminal receipt must stop same-operation re-entry"
    );
    assert!(!retry_update_called.get());
    assert!(!retry_commit_called.get());

    transact_workspace_state_at(&current, &works, &events, &root, |projection, items, _| {
        assert_eq!(
            workspace_assignment_for_session(projection, "session-post-commit-recovery",),
            WorkspaceSessionAssignment::Assigned("work-post-commit-recovery".to_string())
        );
        assert!(items
            .work_items
            .iter()
            .any(|item| item.id == "work-post-commit-recovery"));
        Ok(((), Vec::new()))
    })
    .expect("recover committed Work transaction");

    assert_eq!(
        fs::read_to_string(&events)
            .expect("read recovered events")
            .lines()
            .filter(|line| line.contains(event_id))
            .count(),
        1,
        "recovery must append the Work activation exactly once"
    );
    assert_eq!(
        commit_called.get(),
        1,
        "recovery must not rerun the external generation CAS"
    );
    assert!(!pending_workspace_state_transaction_path(&current).exists());
    assert!(!pending_workspace_state_transaction_path_for_work_items(&works).exists());
}

#[test]
fn workspace_state_transaction_validates_terminal_receipt_before_recovery_side_effects() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("events-is-a-directory");
    let root = temp.path().join("repo");
    fs::create_dir_all(&events).expect("create failing events directory");
    let now = "2026-07-25T10:45:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-receipt-conflict".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(root.clone()),
        branch: Some("work/receipt-conflict".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");
    let current_before = fs::read(&current).expect("read initial current");

    let first = transact_workspace_state_at_with_commit(
        &current,
        &works,
        &events,
        &root,
        "continue-operation-receipt-conflict",
        |projection, _, _| {
            assert!(projection.assign_agent(
                "session-receipt-conflict",
                "work-receipt-conflict",
                None,
                None,
                now,
            ));
            let mut event = WorkEvent::new(WorkEventKind::Resume, "work-receipt-conflict", now);
            event.agent_session_id = Some("session-receipt-conflict".to_string());
            event.status_category = Some(WorkspaceStatusCategory::Active);
            Ok(((), vec![event]))
        },
        || Ok(()),
    );
    assert!(
        first.is_err(),
        "event append failure must leave recovery state"
    );
    assert!(
        pending_workspace_state_transaction_path(&current).exists()
            || pending_workspace_state_transaction_path_for_work_items(&works).exists(),
        "first failure was {first:?}"
    );

    let receipt_path = external_workspace_commit_receipt_path(
        &current,
        &works,
        "continue-operation-receipt-conflict",
    );
    let mut receipt: ExternalWorkspaceCommitReceipt =
        serde_json::from_slice(&fs::read(&receipt_path).expect("read committed receipt"))
            .expect("decode committed receipt");
    receipt.resolution = ExternalWorkspaceCommitResolution::Rejected;
    write_atomic(
        &receipt_path,
        &serde_json::to_vec_pretty(&receipt).expect("encode conflicting receipt"),
    )
    .expect("write conflicting receipt");
    fs::remove_dir(&events).expect("remove failing events directory");

    let recovery = transact_workspace_state_at(&current, &works, &events, &root, |_, _, _| {
        Ok(((), Vec::new()))
    });
    assert!(
        recovery.is_err(),
        "Committed marker plus Rejected receipt must fail closed"
    );
    assert_eq!(fs::read(&current).expect("read current"), current_before);
    assert!(!works.exists());
    assert!(!events.exists());
    assert!(
        pending_workspace_state_transaction_path(&current).exists()
            || pending_workspace_state_transaction_path_for_work_items(&works).exists(),
        "failed validation must preserve recovery evidence"
    );
}

#[test]
fn workspace_state_transaction_reconciles_post_commit_error_without_rerunning_commit() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-25T11:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-post-commit-error".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(root.clone()),
        branch: Some("work/post-commit-error".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");
    let current_before = fs::read(&current).expect("read initial current");
    let commit_called = std::cell::Cell::new(0_u8);
    let external_committed = std::cell::Cell::new(false);
    let event_id = "event-post-commit-error";
    #[cfg(unix)]
    let inherited_description = std::cell::RefCell::new(None);

    let result = transact_workspace_state_at_with_commit(
        &current,
        &works,
        &events,
        &root,
        "continue-operation-response-lost",
        |projection, _, _| {
            assert!(projection.assign_agent(
                "session-post-commit-error",
                "work-post-commit-error",
                None,
                None,
                now,
            ));
            let mut event = WorkEvent::new(WorkEventKind::Resume, "work-post-commit-error", now);
            event.id = event_id.to_string();
            event.agent_session_id = Some("session-post-commit-error".to_string());
            event.status_category = Some(WorkspaceStatusCategory::Active);
            Ok(((), vec![event]))
        },
        || {
            commit_called.set(commit_called.get() + 1);
            external_committed.set(true);
            #[cfg(unix)]
            {
                // A fork inherits this exact open file description even with
                // CLOEXEC, until the child execs. Retain a dup deterministically
                // instead of racing a sibling process or waiting on a clock.
                use std::os::unix::{fs::MetadataExt, io::FromRawFd};
                let lock_path = external_workspace_operation_lock_path(
                    &current,
                    &works,
                    "continue-operation-response-lost",
                );
                let expected = fs::metadata(&lock_path).expect("operation lock inode");
                let duplicate = fs::read_dir("/dev/fd")
                    .expect("open descriptors")
                    .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
                    .find_map(|fd| {
                        // SAFETY: dup returns a new owned descriptor on success;
                        // an entry closed during enumeration simply returns -1.
                        let duplicate = unsafe { libc::dup(fd) };
                        if duplicate < 0 {
                            return None;
                        }
                        let file = unsafe { fs::File::from_raw_fd(duplicate) };
                        let metadata = file.metadata().ok()?;
                        (metadata.dev() == expected.dev() && metadata.ino() == expected.ino())
                            .then_some(file)
                    })
                    .expect("exact operation lock descriptor");
                *inherited_description.borrow_mut() = Some(duplicate);
            }
            Err(GwtError::Other(
                "external commit response was lost".to_string(),
            ))
        },
    );
    assert!(result.is_err());
    assert!(external_committed.get());
    assert_eq!(commit_called.get(), 1);
    assert_eq!(
        fs::read(&current).expect("current remains staged"),
        current_before
    );
    assert!(!works.exists());
    assert!(!events.exists());

    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "continue-operation-response-lost",
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("ledger readback reconciles the committed operation"),
        ExternalWorkspaceCommitResolution::Committed
    );

    assert_eq!(commit_called.get(), 1);
    assert_eq!(
        fs::read_to_string(&events)
            .expect("read reconciled events")
            .lines()
            .filter(|line| line.contains(event_id))
            .count(),
        1
    );
    assert_eq!(
        workspace_assignment_for_session(
            &load_workspace_projection_from_path(&current)
                .expect("load current")
                .expect("current exists"),
            "session-post-commit-error",
        ),
        WorkspaceSessionAssignment::Assigned("work-post-commit-error".to_string())
    );
    assert!(!pending_workspace_state_transaction_path(&current).exists());
    assert!(!pending_workspace_state_transaction_path_for_work_items(&works).exists());
    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "continue-operation-response-lost",
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("matching Committed receipt is idempotent"),
        ExternalWorkspaceCommitResolution::Committed
    );
}

#[test]
fn workspace_state_transaction_recovers_partial_commit_exactly_once() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-15T11:30:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-recovery".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(root.clone()),
        branch: Some("feature/recovery".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).unwrap();

    let mut recovered_current = initial;
    assert!(recovered_current.assign_agent("session-recovery", "work-recovery", None, None, now,));
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-recovery", now);
    event.id = "event-recovery".to_string();
    event.agent_session_id = Some("session-recovery".to_string());
    let mut recovered_works = WorkItemsProjection::empty(now);
    recovered_works.apply_event(event.clone());
    let pending = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: recovered_current,
        work_items: Some(recovered_works),
        events_path: Some(events.clone()),
        events: vec![event.clone()],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    write_atomic(
        &pending_workspace_state_transaction_path(&current),
        &serde_json::to_vec_pretty(&pending).unwrap(),
    )
    .unwrap();
    append_workspace_work_event_to_path(&events, &event).unwrap();

    transact_workspace_state_at(&current, &works, &events, &root, |projection, items, _| {
        assert_eq!(
            workspace_assignment_for_session(projection, "session-recovery"),
            WorkspaceSessionAssignment::Assigned("work-recovery".to_string())
        );
        assert!(items
            .work_items
            .iter()
            .any(|item| item.id == "work-recovery"));
        Ok(((), Vec::new()))
    })
    .unwrap();

    assert!(!pending_workspace_state_transaction_path(&current).exists());
    assert_eq!(
        std::fs::read_to_string(&events)
            .unwrap()
            .lines()
            .filter(|line| line.contains("event-recovery"))
            .count(),
        1,
        "recovery must not duplicate a durable event"
    );
    let saved = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(
        workspace_assignment_for_session(&saved, "session-recovery"),
        WorkspaceSessionAssignment::Assigned("work-recovery".to_string())
    );
}

#[test]
fn pending_workspace_state_transaction_can_be_recovered_without_a_followup_mutation() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home);
    let repo = temp.path().join("repo");
    init_test_git_repo(&repo);
    let current = gwt_workspace_projection_path_for_repo_path(&repo);
    let works = gwt_workspace_work_items_path_for_repo_path(&repo);
    let events = gwt_repo_local_work_events_dir(&repo);
    let legacy_events = gwt_repo_local_work_events_path(&repo);
    let legacy_bytes = b"legacy recovery history must remain frozen\n";
    fs::create_dir_all(legacy_events.parent().expect("legacy parent"))
        .expect("create legacy parent");
    fs::write(&legacy_events, legacy_bytes).expect("seed legacy history");
    let now = "2026-07-27T10:30:00Z".parse::<UtcTimestamp>().unwrap();

    let mut initial = WorkspaceProjection::default_for_project(&repo);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-recovery-only".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(repo.clone()),
        branch: Some("work/recovery-only".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).expect("save initial current");
    save_workspace_work_items_projection_to_path(&works, &WorkItemsProjection::empty(now))
        .expect("save initial works");

    let mut recovered_current = initial;
    assert!(recovered_current.assign_agent(
        "session-recovery-only",
        "work-recovery-only",
        None,
        None,
        now,
    ));
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-recovery-only", now);
    event.id = "event-recovery-only".to_string();
    event.agent_session_id = Some("session-recovery-only".to_string());
    let mut recovered_works = WorkItemsProjection::empty(now);
    recovered_works.apply_event(event.clone());
    let pending = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: WORKSPACE_STATE_TRANSACTION_VERSION,
        transaction_id: Some("transaction-recovery-only".to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: recovered_current,
        work_items: Some(recovered_works),
        events_path: Some(events.clone()),
        events: vec![event.clone()],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    write_pending_transaction_markers(&pending);

    recover_pending_workspace_state_transaction(&repo)
        .expect("recover pending transaction without another mutation");

    let saved_current = load_workspace_projection_from_path(&current)
        .expect("load recovered current")
        .expect("recovered current");
    assert_eq!(
        workspace_assignment_for_session(&saved_current, "session-recovery-only"),
        WorkspaceSessionAssignment::Assigned("work-recovery-only".to_string()),
    );
    let saved_works = load_workspace_work_items_from_path(&works)
        .expect("load recovered works")
        .expect("recovered works");
    assert!(saved_works
        .work_items
        .iter()
        .any(|item| item.id == "work-recovery-only"));
    assert!(pending_workspace_state_transaction_paths(&pending)
        .iter()
        .all(|path| !path.exists()));
    assert_eq!(
        fs::read(gwt_repo_local_work_event_shard_path(&repo, &event.id))
            .expect("recovered v4 shard"),
        canonical_workspace_work_event_bytes(&event, &repo).expect("canonical recovered event")
    );
    assert_eq!(
        fs::read(&legacy_events).expect("read frozen legacy history"),
        legacy_bytes
    );
}

fn write_pending_transaction_markers(transaction: &PendingWorkspaceStateTransaction) {
    let bytes = serde_json::to_vec_pretty(transaction).unwrap();
    for marker_path in pending_workspace_state_transaction_paths(transaction) {
        write_atomic(&marker_path, &bytes).unwrap();
    }
}

fn marker_path_contract_transaction(
    temp: &Path,
    version: u32,
    events_path: PathBuf,
) -> (PendingWorkspaceStateTransaction, PathBuf) {
    let current_path = temp.join("state/current.json");
    let work_items_path = temp.join("state/works.json");
    let project_root = temp.join("repo");
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version,
        transaction_id: Some(format!("marker-path-contract-v{version}")),
        current_path: current_path.clone(),
        work_items_path,
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection: WorkspaceProjection::default_for_project(project_root),
        work_items: None,
        events_path: Some(events_path),
        events: vec![WorkEvent::new(
            WorkEventKind::Update,
            "work-marker-path-contract",
            "2026-08-12T11:00:00Z".parse::<UtcTimestamp>().unwrap(),
        )],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    let marker_path = pending_workspace_state_transaction_path(&current_path);
    (transaction, marker_path)
}

#[test]
fn legacy_v4_recovery_publishes_unwritten_foreign_container_without_blocking_writers() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    let (mut pending, _) = marker_path_contract_transaction(temp.path(), 4, events_dir.clone());
    pending.events[0].execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/legacy-foreign".to_string()),
        worktree_path: Some(temp.path().join("legacy-foreign-worktree")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    let event = &pending.events[0];
    let shard = gwt_work_event_shard_path(&events_dir, &event.id);
    let original = serialized_workspace_work_event_bytes(event).expect("legacy bytes");
    write_pending_transaction_markers(&pending);
    assert!(
        !shard.exists(),
        "interrupted v4 publication has no shard yet"
    );

    mutate_workspace_projection_at(&pending.current_path, &repo, |projection| {
        projection.summary = Some("ordinary writer after v4 recovery".to_string());
        Ok(())
    })
    .expect("historical v4 event must not strand the pending transaction");

    assert_eq!(fs::read(&shard).expect("recovered legacy shard"), original);
    assert!(pending_workspace_state_transaction_paths(&pending)
        .iter()
        .all(|path| !path.exists()));
    assert_eq!(
        load_workspace_projection_from_path(&pending.current_path)
            .unwrap()
            .unwrap()
            .summary
            .as_deref(),
        Some("ordinary writer after v4 recovery")
    );
}

#[test]
fn new_transaction_refuses_foreign_container_before_writing_recovery_markers() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    let (mut transaction, _) = marker_path_contract_transaction(temp.path(), 4, events_dir.clone());
    transaction.events[0].execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/new-foreign".to_string()),
        worktree_path: Some(temp.path().join("new-foreign-worktree")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });

    persist_workspace_state_transaction_locked(&transaction.current_path, &transaction)
        .expect_err("new transactions must retain the exact-root writer contract");

    assert!(pending_workspace_state_transaction_paths(&transaction)
        .iter()
        .all(|path| !path.exists()));
    assert!(!transaction.current_path.exists());
    assert!(!transaction.work_items_path.exists());
    assert!(!events_dir.exists());
}

#[test]
fn transaction_marker_versions_fail_closed_on_mismatched_event_storage() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let legacy_file = gwt_repo_local_work_events_path(&repo);
    let shard_dir = gwt_repo_local_work_events_dir(&repo);

    let v3_state = temp.path().join("v3-directory");
    let (v3_directory, v3_marker) =
        marker_path_contract_transaction(&v3_state, 3, shard_dir.clone());
    write_atomic(
        &v3_marker,
        &serde_json::to_vec_pretty(&v3_directory).expect("serialize v3 marker"),
    )
    .expect("write v3 marker");
    let v3_error = find_pending_workspace_state_transaction(std::slice::from_ref(&v3_marker))
        .expect_err("v3 must retain legacy file semantics");
    assert!(matches!(
        v3_error,
        GwtError::JsonDecode {
            kind: JsonDecodeKind::Malformed,
            ..
        }
    ));
    assert!(v3_marker.is_file(), "malformed marker remains fail-closed");
    assert!(!v3_directory.current_path.exists());
    assert!(!v3_directory.work_items_path.exists());
    assert!(!shard_dir.exists());

    let v4_state = temp.path().join("v4-file");
    let (v4_file, v4_marker) = marker_path_contract_transaction(&v4_state, 4, legacy_file.clone());
    write_atomic(
        &v4_marker,
        &serde_json::to_vec_pretty(&v4_file).expect("serialize v4 marker"),
    )
    .expect("write v4 marker");
    let v4_error = find_pending_workspace_state_transaction(std::slice::from_ref(&v4_marker))
        .expect_err("v4 must carry the canonical shard store directory");
    assert!(matches!(
        v4_error,
        GwtError::JsonDecode {
            kind: JsonDecodeKind::Malformed,
            ..
        }
    ));
    assert!(v4_marker.is_file(), "malformed marker remains fail-closed");
    assert!(!v4_file.current_path.exists());
    assert!(!v4_file.work_items_path.exists());
    assert!(!legacy_file.exists());

    let (v3_file, v3_file_marker) =
        marker_path_contract_transaction(&temp.path().join("valid-v3"), 3, legacy_file);
    validate_pending_workspace_state_transaction(&v3_file, &v3_file_marker)
        .expect("v3 legacy file marker remains compatible");
    let (v4_dir, v4_dir_marker) =
        marker_path_contract_transaction(&temp.path().join("valid-v4"), 4, shard_dir);
    validate_pending_workspace_state_transaction(&v4_dir, &v4_dir_marker)
        .expect("v4 shard-directory marker is canonical");
}

#[test]
fn transaction_marker_comparison_does_not_serialize_projections() {
    // AC-3: a Value tree for 828 Work histories dominated workspace.ensure.
    let source = include_str!("persistence.rs");
    let comparison = source
        .split_once("fn workspace_state_transactions_match_except_external_publication_state(")
        .expect("transaction comparison")
        .1
        .split_once("\nfn ")
        .expect("next function")
        .0;
    assert!(
        !comparison.contains("serde_json::"),
        "transaction comparison must compare typed fields without serializing projections"
    );
}

#[test]
fn workspace_state_transaction_preserves_conflicting_transaction_marker_sets() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("current-state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-25T11:15:00Z".parse::<UtcTimestamp>().unwrap();
    let projection = WorkspaceProjection::default_for_project(&root);
    let transaction_one = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some("conflicting-transaction-one".to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection: projection.clone(),
        work_items: Some(WorkItemsProjection::empty(now)),
        events_path: Some(events.clone()),
        events: Vec::new(),
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    let mut transaction_two = transaction_one.clone();
    transaction_two.transaction_id = Some("conflicting-transaction-two".to_string());
    transaction_two.projection.title = "second transaction".to_string();

    let coordinator =
        pending_workspace_state_transaction_coordinator_path(&transaction_one).unwrap();
    let current_marker = pending_workspace_state_transaction_path(&current);
    let works_marker = pending_workspace_state_transaction_path_for_work_items(&works);
    let transaction_one_bytes = serde_json::to_vec_pretty(&transaction_one).unwrap();
    let transaction_two_bytes = serde_json::to_vec_pretty(&transaction_two).unwrap();
    write_atomic(&coordinator, &transaction_one_bytes).unwrap();
    write_atomic(&current_marker, &transaction_two_bytes).unwrap();
    write_atomic(&works_marker, &transaction_two_bytes).unwrap();

    let result = transact_workspace_state_at(&current, &works, &events, &root, |_, _, _| {
        Ok(((), Vec::new()))
    });
    assert!(
        result.is_err(),
        "mixed transaction ids targeting one path pair must fail closed"
    );
    assert_eq!(fs::read(&coordinator).unwrap(), transaction_one_bytes);
    assert_eq!(fs::read(&current_marker).unwrap(), transaction_two_bytes);
    assert_eq!(fs::read(&works_marker).unwrap(), transaction_two_bytes);
    assert!(!current.exists());
    assert!(!works.exists());
    assert!(!events.exists());
}

#[test]
fn workspace_state_transaction_recovers_committed_copy_from_mixed_external_phases() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home_root = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&home_root);
    let current = temp.path().join("current-state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-25T11:45:00Z".parse::<UtcTimestamp>().unwrap();
    let operation_id = "mixed-phase-committed-operation";
    let mut projection = WorkspaceProjection::default_for_project(&root);
    projection.summary = Some("committed before phase-copy convergence".to_string());
    let mut event = WorkEvent::new(WorkEventKind::Resume, "work-mixed-phase", now);
    event.id = "event-mixed-phase".to_string();
    let mut work_items = WorkItemsProjection::empty(now);
    work_items.apply_event(event.clone());
    let prepared = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some("mixed-phase-transaction".to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection,
        work_items: Some(work_items),
        events_path: Some(events.clone()),
        events: vec![event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: Some(ExternalWorkspaceCommit {
            operation_id: operation_id.to_string(),
            phase: ExternalWorkspaceCommitPhase::Prepared,
            reconciliation_work_items_path: None,
        }),
    };
    let mut committed = prepared.clone();
    committed
        .external_commit
        .as_mut()
        .expect("external commit")
        .phase = ExternalWorkspaceCommitPhase::Committed;
    assert!(
        workspace_state_transactions_match_except_external_publication_state(&prepared, &committed)
    );
    let mut conflicting = committed.clone();
    conflicting.work_items.as_mut().unwrap().work_items[0].title = "conflicting payload".into();
    assert!(
        !workspace_state_transactions_match_except_external_publication_state(
            &prepared,
            &conflicting
        )
    );
    let coordinator =
        pending_workspace_state_transaction_coordinator_path(&prepared).expect("coordinator");
    write_atomic(&coordinator, &serde_json::to_vec_pretty(&prepared).unwrap()).unwrap();
    write_atomic(
        &pending_workspace_state_transaction_path(&current),
        &serde_json::to_vec_pretty(&committed).unwrap(),
    )
    .unwrap();
    write_atomic(
        &pending_workspace_state_transaction_path_for_work_items(&works),
        &serde_json::to_vec_pretty(&prepared).unwrap(),
    )
    .unwrap();

    mutate_workspace_projection_at(&current, &root, |projection| {
        projection.status_text = "ordinary writer followed recovery".to_string();
        Ok(())
    })
    .expect("a Committed copy is authoritative over matching Prepared copies");

    let saved = load_workspace_projection_from_path(&current)
        .unwrap()
        .expect("recovered projection");
    assert_eq!(
        saved.summary.as_deref(),
        Some("committed before phase-copy convergence")
    );
    assert_eq!(saved.status_text, "ordinary writer followed recovery");
    assert!(load_workspace_work_items_from_path(&works)
        .unwrap()
        .expect("recovered Work projection")
        .work_items
        .iter()
        .any(|item| item.id == "work-mixed-phase"));
    assert_eq!(
        std::fs::read_to_string(&events)
            .unwrap()
            .lines()
            .filter(|line| line.contains("event-mixed-phase"))
            .count(),
        1
    );
    assert_eq!(
        load_external_workspace_commit_receipt(&current, &works, operation_id)
            .unwrap()
            .expect("durable terminal receipt")
            .resolution,
        ExternalWorkspaceCommitResolution::Committed
    );
    for path in pending_workspace_state_transaction_paths(&prepared) {
        assert!(
            !path.exists(),
            "recovered marker remained: {}",
            path.display()
        );
    }
}

#[test]
fn workspace_state_transaction_recovers_raw_v1_and_v2_markers() {
    for version in [1_u32, 2_u32] {
        let temp = tempfile::tempdir().expect("tempdir");
        let current = temp.path().join(format!("v{version}/current.json"));
        let works = current.with_file_name("works.json");
        let events = temp
            .path()
            .join(format!("v{version}/repo/.gwt/work/events.jsonl"));
        let root = temp.path().join(format!("v{version}/repo"));
        let now = "2026-07-25T12:00:00Z".parse::<UtcTimestamp>().unwrap()
            + time::Duration::minutes(i64::from(version));
        let mut projection = WorkspaceProjection::default_for_project(&root);
        projection.summary = Some(format!("recovered raw v{version} marker"));
        let work_id = format!("work-raw-v{version}");
        let event_id = format!("event-raw-v{version}");
        let mut event = WorkEvent::new(WorkEventKind::Resume, &work_id, now);
        event.id = event_id.clone();
        let mut work_items = WorkItemsProjection::empty(now);
        work_items.apply_event(event.clone());
        let mut raw = serde_json::json!({
            "version": version,
            "current_path": current,
            "work_items_path": works,
            "projection": projection,
            "work_items": work_items,
            "events_path": events,
            "events": [event],
            "journal_entries": [],
        });
        if version == 2 {
            raw["transaction_id"] =
                serde_json::Value::String(format!("raw-v{version}-transaction"));
            raw["current_precondition"] = serde_json::Value::String("missing".to_string());
            raw["work_items_precondition"] = serde_json::Value::String("missing".to_string());
        }
        let marker = pending_workspace_state_transaction_path(&current);
        write_atomic(&marker, &serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

        mutate_workspace_projection_at(&current, &root, |projection| {
            projection.status_text = format!("ordinary writer after v{version}");
            Ok(())
        })
        .unwrap_or_else(|error| panic!("raw v{version} recovery failed: {error}"));

        let saved = load_workspace_projection_from_path(&current)
            .unwrap()
            .expect("recovered projection");
        assert_eq!(
            saved.summary.as_deref(),
            Some(format!("recovered raw v{version} marker").as_str())
        );
        assert!(load_workspace_work_items_from_path(&works)
            .unwrap()
            .expect("recovered Work projection")
            .work_items
            .iter()
            .any(|item| item.id == work_id));
        assert_eq!(
            std::fs::read_to_string(&events)
                .unwrap()
                .lines()
                .filter(|line| line.contains(&event_id))
                .count(),
            1
        );
        assert!(!marker.exists());
    }
}

#[test]
fn ordinary_current_writer_recovers_pending_transaction_before_mutating() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("current-state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-15T13:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&root);
    initial.agents.push(assigned_agent(
        "session-pending-current",
        "codex",
        "work-before-pending",
    ));
    initial.agents[0].affiliation_status = WorkspaceAgentAffiliationStatus::Unassigned;
    initial.agents[0].workspace_id = None;
    save_workspace_projection_to_path(&current, &initial).unwrap();

    let mut pending_current = initial;
    assert!(pending_current.assign_agent(
        "session-pending-current",
        "work-from-pending",
        None,
        None,
        now,
    ));
    let mut pending_event = WorkEvent::new(WorkEventKind::Start, "work-from-pending", now);
    pending_event.id = "event-from-pending".to_string();
    pending_event.agent_session_id = Some("session-pending-current".to_string());
    let mut pending_works = WorkItemsProjection::empty(now);
    pending_works.apply_event(pending_event.clone());
    write_pending_transaction_markers(&PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: pending_current,
        work_items: Some(pending_works),
        events_path: Some(events.clone()),
        events: vec![pending_event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    });

    mutate_workspace_projection_at(&current, &root, |projection| {
        projection.summary = Some("newer ordinary mutation".to_string());
        Ok(())
    })
    .unwrap();

    let saved = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(
        workspace_assignment_for_session(&saved, "session-pending-current"),
        WorkspaceSessionAssignment::Assigned("work-from-pending".to_string())
    );
    assert_eq!(saved.summary.as_deref(), Some("newer ordinary mutation"));
    assert!(load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap()
        .work_items
        .iter()
        .any(|item| item.id == "work-from-pending"));
    assert!(!pending_workspace_state_transaction_path(&current).exists());
    assert!(!works
        .with_file_name("pending-state-transaction.json")
        .exists());
}

#[test]
fn ordinary_work_event_writer_recovers_pending_transaction_before_appending() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("current-state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-15T13:30:00Z".parse::<UtcTimestamp>().unwrap();
    let initial = WorkspaceProjection::default_for_project(&root);
    let mut pending_current = initial.clone();
    pending_current.summary = Some("pending current".to_string());
    let mut pending_event = WorkEvent::new(WorkEventKind::Start, "work-from-pending", now);
    pending_event.id = "event-from-pending".to_string();
    let mut pending_works = WorkItemsProjection::empty(now);
    pending_works.apply_event(pending_event.clone());
    write_pending_transaction_markers(&PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: pending_current,
        work_items: Some(pending_works),
        events_path: Some(events.clone()),
        events: vec![pending_event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    });

    let mut newer_event = WorkEvent::new(
        WorkEventKind::Start,
        "work-from-ordinary-writer",
        now + time::Duration::minutes(1),
    );
    newer_event.id = "event-from-ordinary-writer".to_string();
    record_workspace_work_event_paths(&works, &events, newer_event).unwrap();

    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert!(saved
        .work_items
        .iter()
        .any(|item| item.id == "work-from-pending"));
    assert!(saved
        .work_items
        .iter()
        .any(|item| item.id == "work-from-ordinary-writer"));
    assert_eq!(
        load_workspace_projection_from_path(&current)
            .unwrap()
            .unwrap()
            .summary
            .as_deref(),
        Some("pending current")
    );
    assert!(!pending_workspace_state_transaction_path(&current).exists());
    assert!(!works
        .with_file_name("pending-state-transaction.json")
        .exists());
}

#[test]
fn one_sided_pending_marker_never_overwrites_a_later_work_event() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("current-state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-15T13:45:00Z".parse::<UtcTimestamp>().unwrap();
    let initial_current = WorkspaceProjection::default_for_project(&root);
    let initial_works = WorkItemsProjection::empty(now);
    save_workspace_projection_to_path(&current, &initial_current).unwrap();
    save_workspace_work_items_projection_to_path(&works, &initial_works).unwrap();
    let current_precondition = workspace_state_file_fingerprint(&current).unwrap();
    let work_items_precondition = workspace_state_file_fingerprint(&works).unwrap();

    let mut committed_current = initial_current;
    committed_current.summary = Some("committed transaction".to_string());
    let mut committed_event = WorkEvent::new(WorkEventKind::Start, "work-committed", now);
    committed_event.id = "event-committed".to_string();
    let mut committed_works = initial_works;
    committed_works.apply_event(committed_event.clone());
    save_workspace_projection_to_path(&current, &committed_current).unwrap();
    save_workspace_work_items_projection_to_path(&works, &committed_works).unwrap();

    let pending = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(current_precondition),
        work_items_precondition: Some(work_items_precondition),
        projection: committed_current,
        work_items: Some(committed_works),
        events_path: Some(events.clone()),
        events: vec![committed_event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    write_pending_transaction_markers(&pending);
    std::fs::remove_file(works.with_file_name("pending-state-transaction.json")).unwrap();

    let mut later_event = WorkEvent::new(
        WorkEventKind::Start,
        "work-after-commit",
        now + time::Duration::minutes(1),
    );
    later_event.id = "event-after-commit".to_string();
    record_workspace_work_event_paths(&works, &events, later_event).unwrap();

    mutate_workspace_projection_at(&current, &root, |projection| {
        projection.status_text = "later current mutation".to_string();
        Ok(())
    })
    .unwrap();

    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert!(saved
        .work_items
        .iter()
        .any(|item| item.id == "work-after-commit"));
}

#[test]
fn coordinator_only_pending_transaction_is_discovered_by_work_writer() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("current-state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-15T13:50:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial_current = WorkspaceProjection::default_for_project(&root);
    initial_current.agents.push(assigned_agent(
        "session-coordinator-only",
        "codex",
        "work-before-coordinator",
    ));
    initial_current.agents[0].affiliation_status = WorkspaceAgentAffiliationStatus::Unassigned;
    initial_current.agents[0].workspace_id = None;
    let initial_works = WorkItemsProjection::empty(now);
    save_workspace_projection_to_path(&current, &initial_current).unwrap();
    save_workspace_work_items_projection_to_path(&works, &initial_works).unwrap();

    let mut pending_current = initial_current;
    assert!(pending_current.assign_agent(
        "session-coordinator-only",
        "work-from-coordinator",
        None,
        None,
        now,
    ));
    let mut pending_event = WorkEvent::new(WorkEventKind::Start, "work-from-coordinator", now);
    pending_event.id = "event-from-coordinator".to_string();
    pending_event.agent_session_id = Some("session-coordinator-only".to_string());
    let mut pending_works = initial_works;
    pending_works.apply_event(pending_event.clone());
    let pending = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: pending_current,
        work_items: Some(pending_works),
        events_path: Some(events.clone()),
        events: vec![pending_event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    let coordinator = pending_workspace_state_transaction_coordinator_path(&pending).unwrap();
    write_atomic(&coordinator, &serde_json::to_vec_pretty(&pending).unwrap()).unwrap();

    let mut later_event = WorkEvent::new(
        WorkEventKind::Start,
        "work-after-coordinator",
        now + time::Duration::minutes(1),
    );
    later_event.id = "event-after-coordinator".to_string();
    record_workspace_work_event_paths(&works, &events, later_event).unwrap();

    let saved_current = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(
        workspace_assignment_for_session(&saved_current, "session-coordinator-only"),
        WorkspaceSessionAssignment::Assigned("work-from-coordinator".to_string())
    );
    let saved_works = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert!(saved_works
        .work_items
        .iter()
        .any(|item| item.id == "work-from-coordinator"));
    assert!(saved_works
        .work_items
        .iter()
        .any(|item| item.id == "work-after-coordinator"));
    assert!(!coordinator.exists());
}

#[test]
fn coordinator_created_while_writer_waits_for_lock_is_recovered_before_operation() {
    use fs2::FileExt;

    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let gwt_home = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&gwt_home);
    let current = temp.path().join("current-state/current.json");
    let works = temp.path().join("work-state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-16T11:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut initial_current = WorkspaceProjection::default_for_project(&root);
    initial_current
        .agents
        .push(unassigned_agent("session-lock-wait-coordinator", "codex"));
    let initial_works = WorkItemsProjection::empty(now);
    save_workspace_projection_to_path(&current, &initial_current).unwrap();
    save_workspace_work_items_projection_to_path(&works, &initial_works).unwrap();

    let base_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(works.with_extension("lock"))
        .unwrap();
    base_lock.lock_exclusive().unwrap();

    let works_for_writer = works.clone();
    let events_for_writer = events.clone();
    let gwt_home_for_writer = gwt_home.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let _home = ScopedHome::set(&gwt_home_for_writer);
        started_tx.send(()).unwrap();
        let mut later = WorkEvent::new(
            WorkEventKind::Start,
            "work-after-lock-wait",
            now + time::Duration::minutes(1),
        );
        later.id = "event-after-lock-wait".to_string();
        record_workspace_work_event_paths(&works_for_writer, &events_for_writer, later)
    });
    started_rx.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !writer.is_finished(),
        "writer must be waiting for the base lock"
    );

    let mut pending_current = initial_current;
    assert!(pending_current.assign_agent(
        "session-lock-wait-coordinator",
        "work-from-lock-wait-coordinator",
        None,
        None,
        now,
    ));
    let mut pending_event =
        WorkEvent::new(WorkEventKind::Start, "work-from-lock-wait-coordinator", now);
    pending_event.id = "event-from-lock-wait-coordinator".to_string();
    pending_event.agent_session_id = Some("session-lock-wait-coordinator".to_string());
    let mut pending_works = initial_works;
    pending_works.apply_event(pending_event.clone());
    let pending = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: pending_current,
        work_items: Some(pending_works),
        events_path: Some(events.clone()),
        events: vec![pending_event],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    let coordinator = pending_workspace_state_transaction_coordinator_path(&pending).unwrap();
    write_atomic(&coordinator, &serde_json::to_vec_pretty(&pending).unwrap()).unwrap();

    FileExt::unlock(&base_lock).unwrap();
    writer.join().unwrap().unwrap();

    let saved_current = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(
        workspace_assignment_for_session(&saved_current, "session-lock-wait-coordinator"),
        WorkspaceSessionAssignment::Assigned("work-from-lock-wait-coordinator".to_string())
    );
    let saved_works = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert!(saved_works
        .work_items
        .iter()
        .any(|item| item.id == "work-from-lock-wait-coordinator"));
    assert!(saved_works
        .work_items
        .iter()
        .any(|item| item.id == "work-after-lock-wait"));
    assert!(!coordinator.exists());
}

#[test]
fn coordinator_only_incompatible_transaction_is_preserved_and_blocks_writer() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let gwt_home = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&gwt_home);
    let current = temp.path().join("current-state/current.json");
    let works = current.with_file_name("works.json");
    let root = temp.path().join("repo");
    let now = "2026-07-16T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: WORKSPACE_STATE_TRANSACTION_VERSION,
        transaction_id: Some("coordinator-only-incompatible".to_string()),
        current_path: current.clone(),
        work_items_path: works,
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection: WorkspaceProjection::default_for_project(&root),
        work_items: Some(WorkItemsProjection::empty(now)),
        events_path: None,
        events: Vec::new(),
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    let coordinator = pending_workspace_state_transaction_coordinator_path(&transaction).unwrap();
    let mut value = serde_json::to_value(&transaction).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("future_schema_field".to_string(), serde_json::json!(true));
    let original = serde_json::to_vec_pretty(&value).unwrap();
    write_atomic(&coordinator, &original).unwrap();
    let operation_ran = std::sync::atomic::AtomicBool::new(false);

    let result = mutate_workspace_projection_at(&current, &root, |_| {
        operation_ran.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    });

    assert!(result.is_err());
    assert!(!operation_ran.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        std::fs::read(&coordinator).expect("incompatible coordinator must remain"),
        original
    );
    assert!(!current.exists(), "writer must not mutate project state");
}

#[test]
fn incompatible_global_coordinator_does_not_block_an_unrelated_project_writer() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let gwt_home = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&gwt_home);
    let current_a = temp.path().join("project-a/current.json");
    let works_a = current_a.with_file_name("works.json");
    let root_a = temp.path().join("repo-a");
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: WORKSPACE_STATE_TRANSACTION_VERSION,
        transaction_id: Some("project-a-incompatible".to_string()),
        current_path: current_a,
        work_items_path: works_a,
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection: WorkspaceProjection::default_for_project(&root_a),
        work_items: None,
        events_path: None,
        events: Vec::new(),
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    let coordinator = pending_workspace_state_transaction_coordinator_path(&transaction).unwrap();
    let mut value = serde_json::to_value(&transaction).unwrap();
    value["projection"]["future_project_a_field"] = serde_json::json!(true);
    let original = serde_json::to_vec_pretty(&value).unwrap();
    write_atomic(&coordinator, &original).unwrap();

    let current_b = temp.path().join("project-b/current.json");
    let root_b = temp.path().join("repo-b");
    mutate_workspace_projection_at(&current_b, &root_b, |projection| {
        projection.summary = Some("project B remains writable".to_string());
        Ok(())
    })
    .expect("an unrelated project must not inspect project A's full transaction schema");

    assert_eq!(
        load_workspace_projection_from_path(&current_b)
            .unwrap()
            .unwrap()
            .summary
            .as_deref(),
        Some("project B remains writable")
    );
    assert_eq!(
        std::fs::read(&coordinator).expect("project A marker must remain"),
        original
    );
}

#[test]
fn split_root_coordinator_uses_writable_gwt_state_and_is_discoverable_by_both_writers() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let gwt_home = temp.path().join("gwt-home");
    let _home = ScopedHome::set(&gwt_home);
    let now = "2026-07-16T09:00:00Z".parse::<UtcTimestamp>().unwrap();

    #[cfg(not(windows))]
    let (current, works) = (
        PathBuf::from("/split-current-state/project/current.json"),
        PathBuf::from("/split-work-state/project/works.json"),
    );
    #[cfg(windows)]
    let (current, works) = (
        PathBuf::from(r"C:\split-current-state\project\current.json"),
        PathBuf::from(r"D:\split-work-state\project\works.json"),
    );

    #[cfg(not(windows))]
    assert_eq!(
        common_path_ancestor(current.parent().unwrap(), works.parent().unwrap()).as_deref(),
        Some(Path::new("/")),
        "fixture roots must meet only at the filesystem root"
    );
    #[cfg(windows)]
    assert!(
        common_path_ancestor(current.parent().unwrap(), works.parent().unwrap()).is_none(),
        "fixture roots must reside on different volumes"
    );

    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: WORKSPACE_STATE_TRANSACTION_VERSION,
        transaction_id: Some("split-root-writable-coordinator".to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection: WorkspaceProjection::default_for_project(current.parent().unwrap()),
        work_items: Some(WorkItemsProjection::empty(now)),
        events_path: None,
        events: Vec::new(),
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    let coordinator = pending_workspace_state_transaction_coordinator_path(&transaction)
        .expect("split roots still require a coordinator");
    assert!(
        coordinator.starts_with(&gwt_home),
        "coordinator must use writable GWT state, got {}",
        coordinator.display()
    );
    write_atomic(
        &coordinator,
        &serde_json::to_vec_pretty(&transaction).unwrap(),
    )
    .unwrap();

    for (writer, lock_target) in [
        ("current", current.with_file_name("works.json")),
        ("Work", works.clone()),
    ] {
        let discovered =
            discover_pending_workspace_state_transaction_coordinators(&[lock_target]).unwrap();
        assert!(
            discovered.contains(&coordinator),
            "{writer} writer must discover the split-root coordinator"
        );
    }
}

#[test]
fn pending_recovery_repairs_partial_jsonl_tails_before_exact_once_append() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let journal = temp.path().join("state/journal.jsonl");
    let root = temp.path().join("repo");
    let now = "2026-07-15T14:00:00Z".parse::<UtcTimestamp>().unwrap();
    let pending_current = WorkspaceProjection::default_for_project(&root);
    let mut event = WorkEvent::new(WorkEventKind::Start, "work-partial-jsonl", now);
    event.id = "event-partial-jsonl".to_string();
    let mut pending_works = WorkItemsProjection::empty(now);
    pending_works.apply_event(event.clone());
    let journal_entry = WorkspaceJournalEntry {
        id: "journal-partial-jsonl".to_string(),
        project_root: root.clone(),
        title: None,
        status_category: Some(WorkspaceStatusCategory::Active),
        status_text: None,
        owner: None,
        next_action: None,
        summary: Some("recover partial journal".to_string()),
        progress_summary: None,
        agent_session_id: None,
        agent_current_focus: None,
        agent_title_summary: None,
        updated_at: now,
    };
    write_pending_transaction_markers(&PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: pending_current,
        work_items: Some(pending_works),
        events_path: Some(events.clone()),
        events: vec![event],
        journal_path: Some(journal.clone()),
        journal_entries: vec![journal_entry],
        external_commit: None,
    });
    std::fs::create_dir_all(events.parent().unwrap()).unwrap();
    std::fs::write(&events, br#"{"id":"event-partial"#).unwrap();
    std::fs::write(&journal, br#"{"id":"journal-partial"#).unwrap();

    transact_workspace_state_at(&current, &works, &events, &root, |_, _, _| {
        Ok(((), Vec::new()))
    })
    .unwrap();

    let event_lines = std::fs::read_to_string(&events).unwrap();
    let journal_lines = std::fs::read_to_string(&journal).unwrap();
    assert_eq!(
        event_lines
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
            .iter()
            .filter(|value| value["id"] == "event-partial-jsonl")
            .count(),
        1
    );
    assert_eq!(
        journal_lines
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
            .iter()
            .filter(|value| value["id"] == "journal-partial-jsonl")
            .count(),
        1
    );
}

#[test]
fn corrupt_pending_transaction_is_quarantined_and_retry_can_write() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let root = temp.path().join("repo");
    let marker = pending_workspace_state_transaction_path(&current);
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, b"{").unwrap();

    let first = mutate_workspace_projection_at(&current, &root, |projection| {
        projection.summary = Some("must wait for a clean retry".to_string());
        Ok(())
    });
    assert!(first.is_err(), "the corrupt WAL must fail closed once");
    assert!(!marker.exists(), "the corrupt WAL must be quarantined");
    assert!(std::fs::read_dir(marker.parent().unwrap())
        .unwrap()
        .filter_map(std::result::Result::ok)
        .any(|entry| entry
            .file_name()
            .to_string_lossy()
            .starts_with("pending-state-transaction.json.corrupt-")));

    mutate_workspace_projection_at(&current, &root, |projection| {
        projection.summary = Some("clean retry".to_string());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        load_workspace_projection_from_path(&current)
            .unwrap()
            .unwrap()
            .summary
            .as_deref(),
        Some("clean retry")
    );
}

#[test]
fn future_pending_transaction_is_preserved_and_blocks_writer() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let works = current.with_file_name("works.json");
    let root = temp.path().join("repo");
    let marker = pending_workspace_state_transaction_path(&current);
    let now = "2026-07-16T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: WORKSPACE_STATE_TRANSACTION_VERSION + 1,
        transaction_id: Some("future-transaction".to_string()),
        current_path: current.clone(),
        work_items_path: works,
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection: WorkspaceProjection::default_for_project(&root),
        work_items: Some(WorkItemsProjection::empty(now)),
        events_path: None,
        events: Vec::new(),
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    write_atomic(&marker, &serde_json::to_vec_pretty(&transaction).unwrap()).unwrap();
    let original = std::fs::read(&marker).unwrap();
    let operation_ran = std::sync::atomic::AtomicBool::new(false);

    let result = mutate_workspace_projection_at(&current, &root, |_| {
        operation_ran.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    });

    assert!(result.is_err());
    assert!(!operation_ran.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        std::fs::read(&marker).expect("future marker must remain in place"),
        original
    );
    assert!(!current.exists(), "writer must not mutate project state");
}

#[test]
fn nested_unknown_pending_transaction_payload_is_preserved_and_blocks_writer() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let works = current.with_file_name("works.json");
    let root = temp.path().join("repo");
    let marker = pending_workspace_state_transaction_path(&current);
    let now = "2026-07-16T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(&root);
    projection
        .agents
        .push(assigned_agent("session-nested", "codex", "work-nested"));
    projection.linked_issues.push(WorkspaceIssueLink {
        number: 2359,
        title: Some("Work projection".to_string()),
        url: None,
    });
    projection.linked_prs.push(WorkspacePrLink {
        number: 3292,
        title: Some("Work projection follow-up".to_string()),
        url: None,
        state: Some("merged".to_string()),
    });
    let mut transaction_event = WorkEvent::new(WorkEventKind::Update, "work-nested", now);
    transaction_event.agent_session_id = Some("session-nested".to_string());
    transaction_event.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/nested".to_string()),
        worktree_path: Some(root.join("work/nested")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: WORKSPACE_STATE_TRANSACTION_VERSION,
        transaction_id: Some("nested-incompatible".to_string()),
        current_path: current.clone(),
        work_items_path: works,
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection,
        work_items: Some(WorkItemsProjection::empty(now)),
        events_path: None,
        events: vec![transaction_event],
        journal_path: Some(temp.path().join("state/journal.jsonl")),
        journal_entries: vec![WorkspaceJournalEntry {
            id: "journal-nested".to_string(),
            project_root: root.clone(),
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: None,
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at: now,
        }],
        external_commit: None,
    };

    for (label, path) in [
        ("projection", vec!["projection", "future_projection_field"]),
        (
            "agent",
            vec!["projection", "agents", "0", "future_agent_field"],
        ),
        (
            "journal",
            vec!["journal_entries", "0", "future_journal_field"],
        ),
        (
            "linked issue",
            vec!["projection", "linked_issues", "0", "future_issue_field"],
        ),
        (
            "linked PR",
            vec!["projection", "linked_prs", "0", "future_pr_field"],
        ),
        (
            "transaction event",
            vec!["events", "0", "future_event_field"],
        ),
        (
            "transaction event container",
            vec![
                "events",
                "0",
                "execution_container",
                "future_container_field",
            ],
        ),
    ] {
        let mut value = serde_json::to_value(&transaction).unwrap();
        let mut target = &mut value;
        for component in &path[..path.len() - 1] {
            target = match target {
                serde_json::Value::Object(object) => object.get_mut(*component).unwrap(),
                serde_json::Value::Array(array) => {
                    array.get_mut(component.parse::<usize>().unwrap()).unwrap()
                }
                _ => unreachable!(),
            };
        }
        target
            .as_object_mut()
            .unwrap()
            .insert(path.last().unwrap().to_string(), serde_json::json!(true));
        write_atomic(&marker, &serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        let original = std::fs::read(&marker).unwrap();
        let operation_ran = std::sync::atomic::AtomicBool::new(false);

        let result = mutate_workspace_projection_at(&current, &root, |_| {
            operation_ran.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });

        assert!(result.is_err(), "nested {label} field must be incompatible");
        assert!(
            !operation_ran.load(std::sync::atomic::Ordering::SeqCst),
            "writer must not run for nested {label} incompatibility"
        );
        assert_eq!(
            std::fs::read(&marker).expect("incompatible marker must remain"),
            original,
            "nested {label} incompatibility must preserve marker bytes"
        );
        assert!(!current.exists(), "writer must not mutate project state");
    }
}

#[test]
fn unreadable_pending_transaction_is_preserved_and_blocks_writer() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let root = temp.path().join("repo");
    let marker = pending_workspace_state_transaction_path(&current);
    std::fs::create_dir_all(&marker).unwrap();
    let operation_ran = std::sync::atomic::AtomicBool::new(false);

    let result = mutate_workspace_projection_at(&current, &root, |_| {
        operation_ran.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    });

    assert!(result.is_err());
    assert!(!operation_ran.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        marker.is_dir(),
        "an unreadable marker must remain in place for a compatible reader or operator"
    );
    assert!(!current.exists(), "writer must not mutate project state");
}

#[test]
fn legacy_journal_read_migration_never_clobbers_canonical_writer_data() {
    let temp = tempfile::tempdir().unwrap();
    let legacy = temp.path().join("legacy/journal.jsonl");
    let canonical = temp.path().join("canonical/journal.jsonl");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"legacy\n").unwrap();
    std::fs::write(&canonical, b"writer\n").unwrap();

    copy_legacy_workspace_file_if_needed(&legacy, &canonical).unwrap();

    assert_eq!(std::fs::read(&canonical).unwrap(), b"writer\n");
}

#[test]
fn journal_update_does_not_publish_current_when_journal_append_fails() {
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let journal = temp.path().join("journal-is-a-directory");
    let root = temp.path().join("repo");
    std::fs::create_dir_all(&journal).unwrap();
    let initial = WorkspaceProjection::default_for_project(&root);
    save_workspace_projection_to_path(&current, &initial).unwrap();

    let result = update_workspace_projection_with_journal_paths_at(
        &current,
        &journal,
        &root,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("must not leak".to_string()),
            progress_summary: None,
            agent_session_id: None,
            agent_current_focus: None,
            agent_title_summary: None,
        },
        "2026-07-15T12:00:00Z".parse::<UtcTimestamp>().unwrap(),
    );
    assert!(result.is_err());
    let saved = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(saved.summary, None);
}

#[test]
fn workspace_journal_event_carries_progress_summary_separately_from_status_summary() {
    let project_root = std::path::PathBuf::from("/repo/workspace-home");
    let updated_at = "2026-06-17T06:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = canonical_work_id(&project_root, Some("develop"), None).unwrap();
    projection.title = "Workspace detail context".to_string();
    projection.summary = Some("Previous latest status".to_string());
    projection.progress_summary = Some("Previous cumulative progress".to_string());

    let entry = WorkspaceJournalEntry {
        id: "journal-progress-summary".to_string(),
        project_root: project_root.clone(),
        title: None,
        status_category: Some(WorkspaceStatusCategory::Active),
        status_text: None,
        owner: Some("SPEC-3075".to_string()),
        next_action: None,
        summary: Some("Latest status snapshot".to_string()),
        progress_summary: Some(
            "Investigated resume persistence, confirmed hook timing, and wired the field."
                .to_string(),
        ),
        agent_session_id: None,
        agent_current_focus: None,
        agent_title_summary: None,
        updated_at,
    };

    let event = super::workspace_work_event_from_journal_entry(&projection, &entry);

    assert_eq!(event.summary.as_deref(), Some("Latest status snapshot"));
    assert_eq!(
        event.progress_summary.as_deref(),
        Some("Investigated resume persistence, confirmed hook timing, and wired the field.")
    );
}

#[test]
fn board_status_event_updates_summary_without_overwriting_progress_summary() {
    let started_at = "2026-06-17T06:05:00Z".parse::<UtcTimestamp>().unwrap();
    let updated_at = "2026-06-17T06:10:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(started_at);
    let mut start = WorkEvent::new(WorkEventKind::Start, "work-progress", started_at);
    start.title = Some("Workspace detail context".to_string());
    start.summary = Some("Initial status".to_string());
    start.progress_summary =
        Some("Implemented resume normalization and isolated the WorkEvent root issue.".to_string());
    projection.apply_event(start);

    let mut board_update = WorkEvent::new(WorkEventKind::Update, "work-progress", updated_at);
    board_update.summary = Some("Posted a short Board status update.".to_string());
    projection.apply_event(board_update);

    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-progress")
        .expect("work item");
    assert_eq!(
        item.summary.as_deref(),
        Some("Posted a short Board status update.")
    );
    assert_eq!(
        item.progress_summary.as_deref(),
        Some("Implemented resume normalization and isolated the WorkEvent root issue.")
    );
}

#[test]
fn workspace_journal_event_records_to_agent_worktree_log() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let project_state_root = temp.path().join("workspace-home");
    let worktree = temp.path().join("workspace-home/work/20260617-0255");
    init_test_git_repo(&worktree);
    let mut projection = WorkspaceProjection::default_for_project(&project_state_root);
    projection.id = canonical_work_id(&project_state_root, Some("develop"), None).unwrap();
    projection.git_details = Some(GitDetails {
        branch: Some("develop".to_string()),
        worktree_path: Some(project_state_root.clone()),
        base_branch: None,
        pr_number: None,
        pr_state: None,
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: false,
        created_at: UtcTimestamp::now(),
    });
    projection.agents.push(WorkspaceAgentSummary {
        session_id: "session-current".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(worktree.clone()),
        branch: Some("work/20260617-0255".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: UtcTimestamp::now(),
    });
    save_workspace_projection(&project_state_root, &projection).expect("seed canonical projection");
    let legacy_events = gwt_repo_local_work_events_path(&worktree);
    fs::create_dir_all(legacy_events.parent().expect("legacy parent"))
        .expect("create legacy parent");
    let legacy_bytes = b"legacy history stays frozen\n";
    fs::write(&legacy_events, legacy_bytes).expect("seed legacy tracked history");

    update_workspace_projection_with_journal_for_work_event_root(
        &project_state_root,
        &worktree,
        WorkspaceProjectionUpdate {
            title: Some("Workspace".to_string()),
            status_category: Some(WorkspaceStatusCategory::Active),
            status_text: None,
            owner: Some("SPEC-2359".to_string()),
            next_action: None,
            summary: Some("Canonical journal update".to_string()),
            progress_summary: None,
            agent_session_id: Some("session-current".to_string()),
            agent_current_focus: Some("修正中".to_string()),
            agent_title_summary: Some("Workspace detail content".to_string()),
        },
        TrackedWorkEventPolicy::Persist,
    )
    .expect("workspace update");

    assert!(
        gwt_workspace_work_items_path_for_repo_path(&project_state_root).is_file(),
        "WorkItems stay in the repo-global Project State root"
    );
    assert!(
        !gwt_workspace_work_items_path_for_repo_path(&worktree).exists(),
        "the exact event worktree must not gain a WorkItems shadow"
    );

    let canonical_journal = gwt_workspace_journal_path_for_repo_path(&project_state_root);
    assert!(
        canonical_journal.is_file(),
        "summary journal stays in the project-state root"
    );

    assert_eq!(
        fs::read(&legacy_events).expect("read frozen legacy events"),
        legacy_bytes,
        "journal writer must not append the legacy monolith"
    );
    let work_items = load_workspace_work_items(&project_state_root)
        .expect("load WorkItems")
        .expect("WorkItems projection");
    let expected_id = canonical_work_id(&worktree, Some("work/20260617-0255"), None).unwrap();
    let event = work_items
        .work_items
        .iter()
        .find(|item| item.id == expected_id)
        .and_then(|item| item.events.last())
        .expect("persisted journal event");
    let shard = gwt_repo_local_work_event_shard_path(&worktree, &event.id);
    assert!(shard.is_file(), "journal event must use an immutable shard");
    assert_eq!(event.work_item_id, expected_id);
    assert_eq!(
        event
            .execution_container
            .as_ref()
            .and_then(|container| container.branch.as_deref()),
        Some("work/20260617-0255")
    );

    let project_state_events = gwt_repo_local_work_events_path(&project_state_root);
    assert!(
        !project_state_events.exists(),
        "session-authored Work event must not be written to the project-state root"
    );
}

// ---------------------------------------------------------------------
// SPEC-2359 T-812 (US-86 / FR-550 / FR-551): a Session-bound sparse
// mutation is authorized against one resolved Work target. The shared
// current projection is ambient state and must never supply that target's
// identity or omitted mutable fields.
// ---------------------------------------------------------------------

const T812_SESSION_ID: &str = "session-bound-update";
const T812_TARGET_WORK_ID: &str = "work-session-bound-target";
const T812_TARGET_BRANCH: &str = "work/session-bound-target";
const T812_TARGET_TITLE: &str = "Target Work title";
const T812_TARGET_INTENT: &str = "Target Work intent";
const T812_TARGET_SUMMARY: &str = "Target Work status";
const T812_TARGET_PROGRESS: &str = "Target Work cumulative progress";
const T812_TARGET_OWNER: &str = "SPEC-target-owner";

const T812_FOREIGN_TITLE: &str = "Foreign shared-current title";
const T812_FOREIGN_SUMMARY: &str = "Foreign shared-current summary";
const T812_FOREIGN_PROGRESS: &str = "Foreign shared-current progress";
const T812_FOREIGN_OWNER: &str = "SPEC-foreign-owner";

type T812ResolvedMutationTarget = SessionBoundWorkspaceMutationTarget;

#[derive(Debug)]
struct T812Fixture {
    target: T812ResolvedMutationTarget,
    current_path: PathBuf,
    work_items_path: PathBuf,
    events_path: PathBuf,
    journal_path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
struct T812WorkspaceStateBytes {
    current: Option<Vec<u8>>,
    work_items: Option<Vec<u8>>,
    events: Option<Vec<u8>>,
    journal: Option<Vec<u8>>,
}

impl T812Fixture {
    fn state_bytes(&self) -> T812WorkspaceStateBytes {
        T812WorkspaceStateBytes {
            current: t812_optional_file_bytes(&self.current_path),
            work_items: t812_optional_file_bytes(&self.work_items_path),
            events: t812_optional_file_bytes(&self.events_path),
            journal: t812_optional_file_bytes(&self.journal_path),
        }
    }
}

fn t812_optional_file_bytes(path: &Path) -> Option<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("read {}: {error}", path.display()),
    }
}

fn t812_seed_session_bound_fixture(temp: &Path) -> T812Fixture {
    let project_state_root = temp.join("workspace-home");
    let work_event_root = temp.join("worktree");
    fs::create_dir_all(&project_state_root).expect("project-state root");
    init_test_git_repo(&work_event_root);

    let seeded_at = "2026-07-22T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut current = WorkspaceProjection::default_for_project(&project_state_root);
    current.id = "work-foreign-shared-current".to_string();
    current.title = T812_FOREIGN_TITLE.to_string();
    current.status_category = WorkspaceStatusCategory::Blocked;
    current.status_text = "Foreign shared-current blocked status".to_string();
    current.summary = Some(T812_FOREIGN_SUMMARY.to_string());
    current.progress_summary = Some(T812_FOREIGN_PROGRESS.to_string());
    current.owner = Some(T812_FOREIGN_OWNER.to_string());
    current.next_action = Some("Foreign shared-current next action".to_string());
    current.agents.push(WorkspaceAgentSummary {
        session_id: T812_SESSION_ID.to_string(),
        window_id: Some("parent-window".to_string()),
        agent_id: "codex".to_string(),
        display_name: "Codex parent".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(work_event_root.clone()),
        branch: Some(T812_TARGET_BRANCH.to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: Some(T812_TARGET_WORK_ID.to_string()),
        updated_at: seeded_at,
    });
    // Seed private inputs without durable publication; each scenario still uses
    // the real transaction writers for the behavior it asserts.
    let current_path = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    fs::create_dir_all(current_path.parent().expect("current directory")).unwrap();
    fs::write(
        &current_path,
        serde_json::to_vec_pretty(&current).expect("current fixture JSON"),
    )
    .expect("seed shared current");
    fs::write(current_path.with_file_name("works.lock"), []).expect("seed current lock");

    let target_container = WorkspaceExecutionContainerRef {
        branch: Some(T812_TARGET_BRANCH.to_string()),
        worktree_path: Some(work_event_root.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };
    let mut target_start = WorkEvent::new(
        WorkEventKind::Start,
        T812_TARGET_WORK_ID,
        seeded_at - time::Duration::minutes(1),
    );
    target_start.title = Some(T812_TARGET_TITLE.to_string());
    target_start.intent = Some(T812_TARGET_INTENT.to_string());
    target_start.summary = Some(T812_TARGET_SUMMARY.to_string());
    target_start.progress_summary = Some(T812_TARGET_PROGRESS.to_string());
    target_start.status_category = Some(WorkspaceStatusCategory::Idle);
    target_start.owner = Some(T812_TARGET_OWNER.to_string());
    target_start.agent_session_id = Some(T812_SESSION_ID.to_string());
    target_start.agent_id = Some("codex".to_string());
    target_start.execution_container = Some(target_container);

    let mut work_items = WorkItemsProjection::empty(target_start.updated_at);
    assert_eq!(
        work_items.apply_event(target_start.clone()),
        WorkEventApplyOutcome::Applied
    );
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    fs::write(
        &work_items_path,
        serde_json::to_vec_pretty(&work_items).expect("Work fixture JSON"),
    )
    .expect("seed target Work");

    let events_path =
        repo_local_work_events_path_with_migration(&work_event_root).expect("resolve event log");
    fs::create_dir_all(events_path.parent().expect("event directory")).unwrap();
    fs::write(
        &events_path,
        format!(
            "{}\n",
            serde_json::to_string(&target_start).expect("event fixture JSON")
        ),
    )
    .expect("seed target event");

    let journal_path = gwt_workspace_journal_path_for_repo_path(&project_state_root);
    let journal = WorkspaceJournalEntry {
        id: "journal-foreign-shared-current".to_string(),
        project_root: project_state_root.clone(),
        title: Some(T812_FOREIGN_TITLE.to_string()),
        status_category: Some(WorkspaceStatusCategory::Blocked),
        status_text: Some("Foreign shared-current blocked status".to_string()),
        owner: Some(T812_FOREIGN_OWNER.to_string()),
        next_action: Some("Foreign shared-current next action".to_string()),
        summary: Some(T812_FOREIGN_SUMMARY.to_string()),
        progress_summary: Some(T812_FOREIGN_PROGRESS.to_string()),
        agent_session_id: None,
        agent_current_focus: None,
        agent_title_summary: None,
        updated_at: seeded_at,
    };
    fs::write(
        &journal_path,
        format!(
            "{}\n",
            serde_json::to_string(&journal).expect("journal fixture JSON")
        ),
    )
    .expect("seed shared-current journal");

    T812Fixture {
        current_path,
        target: T812ResolvedMutationTarget {
            project_state_root,
            work_event_root: work_event_root.clone(),
            session_id: T812_SESSION_ID.to_string(),
            branch_identity: T812_TARGET_BRANCH.to_string(),
            worktree_identity: work_event_root,
            work_id: T812_TARGET_WORK_ID.to_string(),
            owner: Some(T812_TARGET_OWNER.to_string()),
            agent_id: "codex".to_string(),
        },
        work_items_path,
        events_path,
        journal_path,
    }
}

/// Keep the T-812 scenarios focused on persistence semantics; the gwt-layer
/// Session-ledger/runtime revalidation callback is covered at its integration
/// boundary and is intentionally a no-op in these core fixtures.
fn t812_apply_resolved_workspace_update(
    target: &T812ResolvedMutationTarget,
    update: WorkspaceProjectionUpdate,
) -> Result<WorkspaceJournalEntry> {
    update_workspace_projection_with_journal_for_resolved_work_target(
        target,
        update,
        TrackedWorkEventPolicy::Persist,
        |_, _| Ok(()),
        |_, _| Ok(()),
    )
}

#[test]
fn strict_session_update_keeps_legacy_log_frozen_and_creates_first_shard() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let legacy_before = fs::read(&fixture.events_path).expect("read legacy before update");
    let shard_dir = gwt_repo_local_work_events_dir(&fixture.target.work_event_root);
    assert!(
        !shard_dir.exists(),
        "precondition: no empty shard directory"
    );

    t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Active),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("Strict Session shard update".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("strict Session update creates its first shard");

    assert_eq!(
        fs::read(&fixture.events_path).expect("read legacy after update"),
        legacy_before,
        "strict Session writer must not append the legacy monolith"
    );
    let projection = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems projection");
    let event = projection
        .work_items
        .iter()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .and_then(|item| item.events.last())
        .expect("strict Session event");
    assert!(
        gwt_repo_local_work_event_shard_path(&fixture.target.work_event_root, &event.id).is_file(),
        "strict Session event must use an immutable shard"
    );
}

fn t812_read_events(path: &Path) -> Vec<WorkEvent> {
    fs::read_to_string(path)
        .expect("read Work event log")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("parse Work event"))
        .collect()
}

fn t812_assert_rejected_without_mutation(
    result: &Result<WorkspaceJournalEntry>,
    before: &T812WorkspaceStateBytes,
    after: &T812WorkspaceStateBytes,
    scenario: &str,
) {
    assert!(
        result.is_err(),
        "{scenario} must reject the complete transaction, got {result:?}"
    );
    assert_eq!(
        after, before,
        "{scenario} must leave current, works, event log, and journal byte-equivalent"
    );
}

#[derive(Clone, Copy, Debug)]
enum T812AuthorityAmbiguity {
    ConflictingCurrentAgent,
    TerminalSessionShadow,
    TerminalContainerShadow,
}

#[derive(Debug)]
struct T812LegacyExternalFixture {
    fixture: T812Fixture,
    legacy_work_items_path: PathBuf,
    operation_id: String,
    resume_event_id: String,
}

fn t812_prepare_legacy_external_resume(
    temp: &Path,
    label: &str,
    shadow: Option<T812AuthorityAmbiguity>,
) -> T812LegacyExternalFixture {
    let fixture = t812_seed_session_bound_fixture(temp);
    let mut canonical = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load canonical WorkItems")
        .expect("canonical WorkItems");
    let legacy_work_items_path =
        gwt_workspace_work_items_path_for_repo_path(&fixture.target.work_event_root);
    save_workspace_work_items_projection_to_path(&legacy_work_items_path, &canonical)
        .expect("seed legacy WorkItems");
    if let Some(shadow) = shadow {
        let mut other = canonical.work_items[0].clone();
        other.id = format!("legacy-{label}-shadow");
        other.status_category = WorkspaceStatusCategory::Done;
        other.events.clear();
        match shadow {
            T812AuthorityAmbiguity::TerminalSessionShadow => {
                other.execution_containers.clear();
            }
            T812AuthorityAmbiguity::TerminalContainerShadow => {
                other.agents[0].session_id = format!("legacy-{label}-foreign-session");
            }
            T812AuthorityAmbiguity::ConflictingCurrentAgent => {
                unreachable!("legacy fold shadow must belong to WorkItems")
            }
        }
        canonical.work_items.push(other);
        save_workspace_work_items_projection_to_path(&fixture.work_items_path, &canonical)
            .expect("seed canonical authority shadow");
    }

    let operation_id = format!("legacy-t812-{label}");
    let resume_event_id = format!("legacy-t812-resume-{label}");
    let updated_at = canonical
        .work_items
        .iter()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .expect("target Work")
        .updated_at
        + time::Duration::seconds(1);
    let mut resume = WorkEvent::new(WorkEventKind::Resume, T812_TARGET_WORK_ID, updated_at);
    resume.id = resume_event_id.clone();
    resume.owner = Some(T812_TARGET_OWNER.to_string());
    resume.status_category = Some(WorkspaceStatusCategory::Active);
    resume.agent_session_id = Some(T812_SESSION_ID.to_string());
    resume.agent_id = Some("codex".to_string());
    resume.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some(T812_TARGET_BRANCH.to_string()),
        worktree_path: Some(fixture.target.work_event_root.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    let prepared = transact_workspace_state_at_with_commit(
        &fixture.current_path,
        &legacy_work_items_path,
        &fixture.events_path,
        &fixture.target.project_state_root,
        &operation_id,
        |_, _, _| Ok(((), vec![resume])),
        || {
            Err(GwtError::Other(
                "simulated legacy external response loss".to_string(),
            ))
        },
    );
    assert!(prepared.is_err(), "legacy transaction must remain Prepared");
    T812LegacyExternalFixture {
        fixture,
        legacy_work_items_path,
        operation_id,
        resume_event_id,
    }
}

impl T812AuthorityAmbiguity {
    fn label(self) -> &'static str {
        match self {
            Self::ConflictingCurrentAgent => "conflicting current Agent authority",
            Self::TerminalSessionShadow => "terminal Session shadow",
            Self::TerminalContainerShadow => "terminal container shadow",
        }
    }
}

fn t812_inject_authority_ambiguity(fixture: &T812Fixture, ambiguity: T812AuthorityAmbiguity) {
    match ambiguity {
        T812AuthorityAmbiguity::ConflictingCurrentAgent => {
            let mut current = load_workspace_projection_from_path(&fixture.current_path)
                .expect("load current for conflicting Agent")
                .expect("current for conflicting Agent");
            let mut conflicting = current.agents[0].clone();
            conflicting.workspace_id = Some("work-conflicting-current".to_string());
            conflicting.updated_at -= time::Duration::seconds(1);
            current.agents.push(conflicting);
            save_workspace_projection_to_path(&fixture.current_path, &current)
                .expect("seed conflicting current Agent authority");
        }
        T812AuthorityAmbiguity::TerminalSessionShadow
        | T812AuthorityAmbiguity::TerminalContainerShadow => {
            let mut work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
                .expect("load WorkItems for authority shadow")
                .expect("WorkItems for authority shadow");
            let mut shadow = work_items.work_items[0].clone();
            shadow.id = match ambiguity {
                T812AuthorityAmbiguity::TerminalSessionShadow => {
                    "work-terminal-session-shadow".to_string()
                }
                T812AuthorityAmbiguity::TerminalContainerShadow => {
                    "work-terminal-container-shadow".to_string()
                }
                T812AuthorityAmbiguity::ConflictingCurrentAgent => unreachable!(),
            };
            shadow.status_category = WorkspaceStatusCategory::Done;
            shadow.events.clear();
            match ambiguity {
                T812AuthorityAmbiguity::TerminalSessionShadow => {
                    shadow.execution_containers.clear();
                }
                T812AuthorityAmbiguity::TerminalContainerShadow => {
                    shadow.agents[0].session_id = "foreign-shadow-session".to_string();
                }
                T812AuthorityAmbiguity::ConflictingCurrentAgent => unreachable!(),
            }
            work_items.work_items.push(shadow);
            save_workspace_work_items_projection_to_path(&fixture.work_items_path, &work_items)
                .expect("seed terminal authority shadow");
        }
    }
}

fn t812_inject_container_shadow(
    fixture: &T812Fixture,
    shadow_id: &str,
    status: WorkspaceStatusCategory,
    session_id: &str,
    discarded: bool,
) {
    let mut work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems for container shadow")
        .expect("WorkItems for container shadow");
    let mut shadow = work_items.work_items[0].clone();
    shadow.id = shadow_id.to_string();
    shadow.status_category = status;
    shadow.events.clear();
    shadow.agents[0].session_id = session_id.to_string();
    shadow.discarded = discarded;
    shadow.discarded_at = discarded.then_some(shadow.updated_at);
    work_items.work_items.push(shadow);
    save_workspace_work_items_projection_to_path(&fixture.work_items_path, &work_items)
        .expect("seed container shadow");
}

#[test]
fn legacy_reconciliation_assigned_target_scope_ignores_unresolvable_unrelated_agent() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let mut projection = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current")
        .expect("current");
    let mut stale = projection.agents[0].clone();
    stale.session_id = "unrelated-stale-session".to_string();
    stale.workspace_id = Some("work-unrelated-stale".to_string());
    stale.worktree_path = Some(temp.path().join("deleted-unrelated-worktree"));
    stale.updated_at += time::Duration::seconds(1);
    projection.agents.push(stale);
    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems");

    validate_legacy_reconciliation_assigned_targets(
        &projection,
        &work_items,
        &fixture.target.work_event_root,
        "legacy receipt reconciliation test",
    )
    .expect("an unrelated deleted Agent worktree must be outside reconciliation scope");
}

#[test]
fn legacy_reconciliation_assigned_target_scope_rejects_unresolvable_authoritative_root() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let projection = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current")
        .expect("current");
    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems");

    let result = validate_legacy_reconciliation_assigned_targets(
        &projection,
        &work_items,
        &temp.path().join("deleted-authoritative-worktree"),
        "legacy receipt reconciliation test",
    );

    assert!(
        result.is_err(),
        "an unresolvable authoritative work-event root must fail closed"
    );
}

#[test]
fn session_bound_work_authority_uniqueness_ignores_unresolvable_foreign_container() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    t812_inject_authority_ambiguity(&fixture, T812AuthorityAmbiguity::TerminalContainerShadow);
    let mut work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems");
    work_items
        .work_items
        .iter_mut()
        .find(|item| item.id == "work-terminal-container-shadow")
        .expect("foreign container shadow")
        .execution_containers[0]
        .worktree_path = Some(temp.path().join("deleted-foreign-worktree"));

    validate_session_bound_work_authority_uniqueness(
        &work_items,
        T812_TARGET_WORK_ID,
        T812_SESSION_ID,
        T812_TARGET_BRANCH,
        &fixture.target.worktree_identity,
        "Session-bound workspace test",
    )
    .expect("a deleted foreign container cannot be current Work authority");
}

#[test]
fn session_bound_work_authority_uniqueness_rejects_unresolvable_authoritative_target() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    t812_inject_authority_ambiguity(&fixture, T812AuthorityAmbiguity::TerminalContainerShadow);
    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems");

    let result = validate_session_bound_work_authority_uniqueness(
        &work_items,
        T812_TARGET_WORK_ID,
        T812_SESSION_ID,
        T812_TARGET_BRANCH,
        &temp.path().join("deleted-authoritative-worktree"),
        "Session-bound workspace test",
    );

    assert!(
        result.is_err(),
        "an unresolvable authoritative target must fail closed"
    );
}

#[test]
fn session_bound_update_ignores_terminal_and_paused_foreign_container_history() {
    // Tests update authority beside historical containers, not crash durability.
    let _sync = TestSyncPolicy::new(true);
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for (label, status, discarded) in [
        ("terminal", WorkspaceStatusCategory::Done, false),
        ("paused", WorkspaceStatusCategory::Idle, false),
        ("discarded", WorkspaceStatusCategory::Active, true),
    ] {
        let fixture = t812_seed_session_bound_fixture(&temp.path().join(label));
        t812_inject_container_shadow(
            &fixture,
            "work-foreign-container-history",
            status,
            "foreign-shadow-session",
            discarded,
        );

        t812_apply_resolved_workspace_update(
            &fixture.target,
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: Some(format!("accepted beside {label} foreign history")),
                progress_summary: None,
                agent_session_id: Some(T812_SESSION_ID.to_string()),
                agent_current_focus: None,
                agent_title_summary: None,
            },
        )
        .expect("foreign terminal/paused history must not shadow exact current authority");

        let after = load_workspace_work_items_from_path(&fixture.work_items_path)
            .expect("reload WorkItems")
            .expect("reloaded WorkItems");
        let historical = after
            .work_items
            .iter()
            .find(|item| item.id == "work-foreign-container-history")
            .expect("historical Work remains auditable");
        assert_eq!(historical.status_category, status);
        assert_eq!(historical.discarded, discarded);
        assert_eq!(
            historical.agents[0].session_id, "foreign-shadow-session",
            "the transaction must not rewrite historical authority"
        );
    }
}

#[test]
fn session_bound_terminalization_ignores_terminal_and_paused_foreign_container_history() {
    // Tests terminal authority beside historical containers, not crash durability.
    let _sync = TestSyncPolicy::new(true);
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for (label, status, discarded) in [
        ("terminal", WorkspaceStatusCategory::Done, false),
        ("paused", WorkspaceStatusCategory::Idle, false),
        ("discarded", WorkspaceStatusCategory::Active, true),
    ] {
        let fixture = t812_seed_session_bound_fixture(&temp.path().join(format!("close-{label}")));
        t812_inject_container_shadow(
            &fixture,
            "work-foreign-container-history",
            status,
            "foreign-shadow-session",
            discarded,
        );

        let target = SessionBoundWorkspaceTerminalTarget {
            project_state_root: fixture.target.project_state_root.clone(),
            work_event_root: fixture.target.work_event_root.clone(),
            session_id: fixture.target.session_id.clone(),
            branch_identity: fixture.target.branch_identity.clone(),
            worktree_identity: fixture.target.worktree_identity.clone(),
            owner: fixture.target.owner.clone(),
            agent_id: fixture.target.agent_id.clone(),
        };
        assert_eq!(
            emit_workspace_terminal_event_for_resolved_work_target(
                &target,
                WorkCloseKind::Done,
                UtcTimestamp::now(),
                |_, _| Ok(()),
            )
            .expect("foreign terminal/paused history must not block terminalization"),
            WorkspaceTerminalEventOutcome::Emitted
        );

        let after = load_workspace_work_items_from_path(&fixture.work_items_path)
            .expect("reload WorkItems")
            .expect("reloaded WorkItems");
        assert_eq!(
            after
                .work_items
                .iter()
                .find(|item| item.id == "work-foreign-container-history")
                .expect("historical Work remains auditable")
                .status_category,
            status
        );
        assert_eq!(
            after
                .work_items
                .iter()
                .find(|item| item.id == "work-foreign-container-history")
                .expect("historical Work remains auditable")
                .discarded,
            discarded
        );
    }
}

#[test]
fn session_bound_update_rejects_nonhistorical_or_current_paused_container_shadows() {
    // Tests authority rejection and unchanged bytes, not crash durability.
    let _sync = TestSyncPolicy::new(true);
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for (label, status, current_session) in [
        ("foreign-active", WorkspaceStatusCategory::Active, false),
        ("foreign-blocked", WorkspaceStatusCategory::Blocked, false),
        ("foreign-unknown", WorkspaceStatusCategory::Unknown, false),
        ("current-paused", WorkspaceStatusCategory::Idle, true),
    ] {
        let fixture = t812_seed_session_bound_fixture(&temp.path().join(label));
        t812_inject_container_shadow(
            &fixture,
            &format!("work-{label}-shadow"),
            status,
            if current_session {
                T812_SESSION_ID
            } else {
                "foreign-shadow-session"
            },
            false,
        );
        let before = fixture.state_bytes();
        let result = t812_apply_resolved_workspace_update(
            &fixture.target,
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: Some("must not cross nonhistorical authority".to_string()),
                progress_summary: None,
                agent_session_id: Some(T812_SESSION_ID.to_string()),
                agent_current_focus: None,
                agent_title_summary: None,
            },
        );
        let after = fixture.state_bytes();

        t812_assert_rejected_without_mutation(&result, &before, &after, label);
    }
}

#[test]
fn session_bound_terminalization_rejects_nonhistorical_or_current_paused_container_shadows() {
    // Tests terminal authority rejection and unchanged ledgers, not crash durability.
    let _sync = TestSyncPolicy::new(true);
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for (label, status, current_session) in [
        ("foreign-active", WorkspaceStatusCategory::Active, false),
        ("foreign-blocked", WorkspaceStatusCategory::Blocked, false),
        ("foreign-unknown", WorkspaceStatusCategory::Unknown, false),
        ("current-paused", WorkspaceStatusCategory::Idle, true),
    ] {
        let fixture = t812_seed_session_bound_fixture(&temp.path().join(format!("close-{label}")));
        t812_inject_container_shadow(
            &fixture,
            &format!("work-{label}-shadow"),
            status,
            if current_session {
                T812_SESSION_ID
            } else {
                "foreign-shadow-session"
            },
            false,
        );
        let target = SessionBoundWorkspaceTerminalTarget {
            project_state_root: fixture.target.project_state_root.clone(),
            work_event_root: fixture.target.work_event_root.clone(),
            session_id: fixture.target.session_id.clone(),
            branch_identity: fixture.target.branch_identity.clone(),
            worktree_identity: fixture.target.worktree_identity.clone(),
            owner: fixture.target.owner.clone(),
            agent_id: fixture.target.agent_id.clone(),
        };
        let close_ledger =
            gwt_workspace_work_events_closed_path_for_repo_path(&target.project_state_root);
        let before = fixture.state_bytes();
        let close_before = t812_optional_file_bytes(&close_ledger);
        let result = emit_workspace_terminal_event_for_resolved_work_target(
            &target,
            WorkCloseKind::Done,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        );
        let after = fixture.state_bytes();

        assert!(result.is_err(), "{label} must fail closed");
        assert_eq!(after, before, "{label} changed Work state");
        assert_eq!(
            t812_optional_file_bytes(&close_ledger),
            close_before,
            "{label} changed the close ledger"
        );
    }
}

#[test]
fn session_bound_update_rejects_conflicting_current_authority_shadows() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for ambiguity in [
        T812AuthorityAmbiguity::ConflictingCurrentAgent,
        T812AuthorityAmbiguity::TerminalSessionShadow,
    ] {
        let fixture =
            t812_seed_session_bound_fixture(&temp.path().join(ambiguity.label().replace(' ', "-")));
        t812_inject_authority_ambiguity(&fixture, ambiguity);
        let before = fixture.state_bytes();

        let result = t812_apply_resolved_workspace_update(
            &fixture.target,
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: Some("must not cross ambiguous authority".to_string()),
                progress_summary: None,
                agent_session_id: Some(T812_SESSION_ID.to_string()),
                agent_current_focus: None,
                agent_title_summary: None,
            },
        );
        let after = fixture.state_bytes();

        t812_assert_rejected_without_mutation(&result, &before, &after, ambiguity.label());
    }
}

#[test]
fn session_bound_terminalization_rejects_conflicting_current_authority_shadows() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for ambiguity in [
        T812AuthorityAmbiguity::ConflictingCurrentAgent,
        T812AuthorityAmbiguity::TerminalSessionShadow,
    ] {
        let fixture = t812_seed_session_bound_fixture(
            &temp
                .path()
                .join(format!("terminal-{}", ambiguity.label().replace(' ', "-"))),
        );
        t812_inject_authority_ambiguity(&fixture, ambiguity);
        let target = SessionBoundWorkspaceTerminalTarget {
            project_state_root: fixture.target.project_state_root.clone(),
            work_event_root: fixture.target.work_event_root.clone(),
            session_id: fixture.target.session_id.clone(),
            branch_identity: fixture.target.branch_identity.clone(),
            worktree_identity: fixture.target.worktree_identity.clone(),
            owner: fixture.target.owner.clone(),
            agent_id: fixture.target.agent_id.clone(),
        };
        let close_ledger =
            gwt_workspace_work_events_closed_path_for_repo_path(&target.project_state_root);
        let before = fixture.state_bytes();
        let close_before = t812_optional_file_bytes(&close_ledger);

        let result = emit_workspace_terminal_event_for_resolved_work_target(
            &target,
            WorkCloseKind::Done,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        );
        let after = fixture.state_bytes();

        assert!(result.is_err(), "{} must fail closed", ambiguity.label());
        assert_eq!(after, before, "{} changed Work state", ambiguity.label());
        assert_eq!(
            t812_optional_file_bytes(&close_ledger),
            close_before,
            "{} changed the close ledger",
            ambiguity.label()
        );
    }
}

#[test]
fn external_recovery_snapshot_preserves_legacy_split_pair_and_receipt_reconciliation() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().unwrap();
    for committed in [false, true] {
        let label = if committed {
            "typed-committed"
        } else {
            "typed-cancelled"
        };
        let legacy = t812_prepare_legacy_external_resume(&temp.path().join(label), label, None);
        let target = &legacy.fixture.target;
        let marker = pending_workspace_state_transaction_path(&legacy.fixture.current_path);
        let before = fs::read(&marker).unwrap();
        let canonical_before = fs::read(&legacy.fixture.work_items_path).unwrap();
        let transaction: PendingWorkspaceStateTransaction =
            serde_json::from_slice(&before).unwrap();
        if !committed {
            // A pre-split transaction remains discoverable from its legacy
            // WorkItems marker even without a current/coordinator copy.
            fs::remove_file(&marker).unwrap();
            fs::remove_file(
                pending_workspace_state_transaction_coordinator_path(&transaction).unwrap(),
            )
            .unwrap();
        }
        if committed {
            persist_external_workspace_commit_receipt(
                &legacy.fixture.current_path,
                &legacy.legacy_work_items_path,
                &legacy.operation_id,
                &transaction,
                ExternalWorkspaceCommitResolution::Committed,
            )
            .unwrap();
        }
        let recovery = inspect_workspace_state_external_commit_recovery_for_work_event_root(
            &target.project_state_root,
            &target.work_event_root,
        )
        .unwrap()
        .unwrap();
        if !committed {
            assert!(!marker.exists(), "inspection must remain read-only");
            write_workspace_state_transaction_markers(&transaction, false).unwrap();
        }
        assert_eq!(recovery.current_path, legacy.fixture.current_path);
        assert_eq!(recovery.work_items_path, legacy.legacy_work_items_path);
        assert_eq!(
            recovery.project_state_root.as_ref(),
            Some(&target.project_state_root)
        );
        assert_eq!(
            recovery.resolution,
            committed.then_some(ExternalWorkspaceCommitResolution::Committed)
        );
        assert!(matches!(
            inspect_workspace_state_external_commit_recovery_for_work_event_root(
                &target.project_state_root,
                &temp.path().join("foreign-root"),
            ),
            Err(GwtError::ExternalWorkspacePathPairMismatch { .. })
        ));
        assert_eq!(fs::read(&marker).unwrap(), before);
        let mut foreign = recovery.clone();
        foreign.work_items_path = legacy.fixture.work_items_path.clone();
        assert!(resolve_workspace_state_external_commit_recovery(&foreign).is_err());
        assert_eq!(fs::read(&marker).unwrap(), before);
        let expected = if committed {
            ExternalWorkspaceCommitResolution::Committed
        } else {
            ExternalWorkspaceCommitResolution::Rejected
        };
        assert_eq!(
            resolve_workspace_state_external_commit_recovery(&recovery).unwrap(),
            expected
        );
        if committed {
            // Receipt-only retries must still fold legacy events into canonical WorkItems.
            let mut canonical =
                load_workspace_work_items_from_path(&legacy.fixture.work_items_path)
                    .unwrap()
                    .unwrap();
            for item in &mut canonical.work_items {
                item.events
                    .retain(|event| event.id != legacy.resume_event_id);
            }
            save_workspace_work_items_projection_to_path(
                &legacy.fixture.work_items_path,
                &canonical,
            )
            .unwrap();
        }
        assert_eq!(
            resolve_workspace_state_external_commit_recovery(&recovery).unwrap(),
            expected
        );
        if committed {
            let canonical = load_workspace_work_items_from_path(&legacy.fixture.work_items_path)
                .unwrap()
                .unwrap();
            assert!(canonical
                .work_items
                .iter()
                .flat_map(|item| &item.events)
                .any(|event| event.id == legacy.resume_event_id));
            assert_eq!(
                t812_read_events(&legacy.fixture.events_path)
                    .iter()
                    .filter(|event| event.id == legacy.resume_event_id)
                    .count(),
                1
            );
        } else {
            assert_eq!(
                fs::read(&legacy.fixture.work_items_path).unwrap(),
                canonical_before
            );
        }
    }
}

#[test]
fn legacy_external_fold_rejects_terminal_authority_shadows_and_keeps_reconciliation_pending() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for shadow in [
        T812AuthorityAmbiguity::TerminalSessionShadow,
        T812AuthorityAmbiguity::TerminalContainerShadow,
    ] {
        let label = shadow.label().replace(' ', "-");
        let legacy =
            t812_prepare_legacy_external_resume(&temp.path().join(&label), &label, Some(shadow));
        let canonical_before = fs::read(&legacy.fixture.work_items_path).expect("canonical bytes");
        let tracked_before = fs::read(&legacy.fixture.events_path).expect("tracked bytes");

        let error = resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &legacy.fixture.target.project_state_root,
            &legacy.fixture.target.work_event_root,
            &legacy.operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect_err("ambiguous canonical authority must reject the fold");
        assert!(
            error.to_string().contains("multiple Works"),
            "unexpected fold error for {label}: {error}"
        );
        assert_eq!(
            fs::read(&legacy.fixture.work_items_path).expect("canonical after"),
            canonical_before,
            "{label} changed canonical WorkItems"
        );
        assert_eq!(
            fs::read(&legacy.fixture.events_path).expect("tracked after"),
            tracked_before,
            "{label} published the legacy tracked event before reconciliation"
        );
        assert_eq!(
            workspace_state_external_commit_resolution_at(
                &legacy.fixture.current_path,
                &legacy.legacy_work_items_path,
                &legacy.operation_id,
            )
            .expect("read reconciliation state"),
            ExternalWorkspaceCommitResolution::Busy,
            "{label} must retain the committed reconciliation marker"
        );
        let bypass = resolve_workspace_state_external_commit_at(
            &legacy.fixture.current_path,
            &legacy.legacy_work_items_path,
            &legacy.operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect_err("generic resolution must not bypass canonical reconciliation");
        assert!(
            bypass
                .to_string()
                .contains("requires canonical reconciliation"),
            "unexpected generic resolver error: {bypass}"
        );
        let ordinary = transact_workspace_state_for_work_event_root(
            &legacy.fixture.target.project_state_root,
            &legacy.fixture.target.work_event_root,
            |_, _, _| Ok(((), Vec::new())),
        )
        .expect_err("ordinary recovery must not bypass canonical reconciliation");
        assert!(
            ordinary
                .to_string()
                .contains("requires canonical reconciliation"),
            "unexpected ordinary recovery error: {ordinary}"
        );
    }
}

#[test]
fn legacy_external_commit_waits_for_canonical_lock_before_publication() {
    use fs2::FileExt;
    use std::sync::mpsc;
    use std::time::Duration;

    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let legacy = t812_prepare_legacy_external_resume(temp.path(), "atomic-lock", None);
    let lock_path = legacy.fixture.work_items_path.with_extension("lock");
    let canonical_lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open canonical lock");
    canonical_lock
        .lock_exclusive()
        .expect("hold canonical WorkItems lock");

    let project_state_root = legacy.fixture.target.project_state_root.clone();
    let work_event_root = legacy.fixture.target.work_event_root.clone();
    let operation_id = legacy.operation_id.clone();
    let thread_home = home.path().to_path_buf();
    let (started_tx, started_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let resolver = std::thread::spawn(move || {
        let _home = ScopedHome::set(&thread_home);
        started_tx.send(()).expect("signal resolver start");
        let result = resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &project_state_root,
            &work_event_root,
            &operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        );
        result_tx.send(result).expect("send resolver result");
    });
    started_rx.recv().expect("resolver started");
    assert!(
        result_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "legacy resolution must wait while canonical WorkItems is locked"
    );
    let pending: PendingWorkspaceStateTransaction = serde_json::from_slice(
        &fs::read(pending_workspace_state_transaction_path(
            &legacy.fixture.current_path,
        ))
        .expect("read pending transaction"),
    )
    .expect("parse pending transaction");
    assert_eq!(
        pending
            .external_commit
            .as_ref()
            .expect("external metadata")
            .phase,
        ExternalWorkspaceCommitPhase::Prepared,
        "legacy Work must not publish before the canonical lock is acquired"
    );

    FileExt::unlock(&canonical_lock).expect("release canonical lock");
    assert_eq!(
        result_rx
            // Publication includes multiple sync_all calls. This is a hang
            // guard, not a latency assertion on a saturated Windows runner.
            .recv_timeout(Duration::from_secs(30))
            .expect("resolver completion")
            .expect("resolve legacy transaction"),
        ExternalWorkspaceCommitResolution::Committed
    );
    resolver.join().expect("join resolver");
    let canonical = load_workspace_work_items_from_path(&legacy.fixture.work_items_path)
        .expect("load canonical after commit")
        .expect("canonical after commit");
    assert!(canonical
        .work_items
        .iter()
        .flat_map(|item| item.events.iter())
        .any(|event| event.id == legacy.resume_event_id));
    assert_eq!(
        t812_read_events(&legacy.fixture.events_path)
            .iter()
            .filter(|event| event.id == legacy.resume_event_id)
            .count(),
        1,
        "tracked legacy event must publish exactly once"
    );
}

#[test]
fn legacy_external_reconciliation_recovers_partially_promoted_marker_copies() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let legacy = t812_prepare_legacy_external_resume(temp.path(), "partial-obligation", None);
    let current_marker = pending_workspace_state_transaction_path(&legacy.fixture.current_path);
    let mut promoted: PendingWorkspaceStateTransaction =
        serde_json::from_slice(&fs::read(&current_marker).expect("read prepared marker"))
            .expect("parse prepared marker");
    promoted
        .external_commit
        .as_mut()
        .expect("external metadata")
        .reconciliation_work_items_path = Some(legacy.fixture.work_items_path.clone());
    let coordinator = pending_workspace_state_transaction_coordinator_path(&promoted)
        .expect("transaction coordinator");
    write_atomic(
        &coordinator,
        &serde_json::to_vec_pretty(&promoted).expect("serialize promoted marker"),
    )
    .expect("simulate coordinator-only obligation promotion");

    let generic = resolve_workspace_state_external_commit_at(
        &legacy.fixture.current_path,
        &legacy.legacy_work_items_path,
        &legacy.operation_id,
        ExternalWorkspaceCommitDecision::Commit,
    )
    .expect_err("generic resolver must preserve the partially promoted obligation");
    assert!(
        generic
            .to_string()
            .contains("requires canonical reconciliation"),
        "unexpected generic resolver error: {generic}"
    );
    assert_eq!(
        resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &legacy.fixture.target.project_state_root,
            &legacy.fixture.target.work_event_root,
            &legacy.operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("specialized retry must converge mixed marker copies"),
        ExternalWorkspaceCommitResolution::Committed
    );
    let canonical = load_workspace_work_items_from_path(&legacy.fixture.work_items_path)
        .expect("load canonical")
        .expect("canonical");
    assert!(canonical
        .work_items
        .iter()
        .flat_map(|item| item.events.iter())
        .any(|event| event.id == legacy.resume_event_id));
}

#[derive(Clone, Copy, Debug)]
enum T812LegacyTargetAmbiguity {
    DuplicateWorkId,
    DuplicateSessionRef,
    DuplicateContainer,
    EventUnderForeignWork,
}

impl T812LegacyTargetAmbiguity {
    fn label(self) -> &'static str {
        match self {
            Self::DuplicateWorkId => "duplicate-work-id",
            Self::DuplicateSessionRef => "duplicate-session-ref",
            Self::DuplicateContainer => "duplicate-container",
            Self::EventUnderForeignWork => "event-under-foreign-work",
        }
    }
}

#[test]
fn legacy_external_fold_rejects_target_local_authority_ambiguity() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for ambiguity in [
        T812LegacyTargetAmbiguity::DuplicateWorkId,
        T812LegacyTargetAmbiguity::DuplicateSessionRef,
        T812LegacyTargetAmbiguity::DuplicateContainer,
        T812LegacyTargetAmbiguity::EventUnderForeignWork,
    ] {
        let label = ambiguity.label();
        let legacy = t812_prepare_legacy_external_resume(&temp.path().join(label), label, None);
        let mut canonical = load_workspace_work_items_from_path(&legacy.fixture.work_items_path)
            .expect("load canonical")
            .expect("canonical");
        match ambiguity {
            T812LegacyTargetAmbiguity::DuplicateWorkId => {
                let mut duplicate = canonical.work_items[0].clone();
                duplicate.agents.clear();
                duplicate.execution_containers.clear();
                duplicate.events.clear();
                canonical.work_items.push(duplicate);
            }
            T812LegacyTargetAmbiguity::DuplicateSessionRef => {
                let duplicate = canonical.work_items[0].agents[0].clone();
                canonical.work_items[0].agents.push(duplicate);
            }
            T812LegacyTargetAmbiguity::DuplicateContainer => {
                let duplicate = canonical.work_items[0].execution_containers[0].clone();
                canonical.work_items[0].execution_containers.push(duplicate);
            }
            T812LegacyTargetAmbiguity::EventUnderForeignWork => {
                let pending: PendingWorkspaceStateTransaction = serde_json::from_slice(
                    &fs::read(pending_workspace_state_transaction_path(
                        &legacy.fixture.current_path,
                    ))
                    .expect("read pending transaction"),
                )
                .expect("parse pending transaction");
                let resume = pending.events[0].clone();
                let mut foreign = canonical.work_items[0].clone();
                foreign.id = "foreign-event-parent".to_string();
                foreign.agents.clear();
                foreign.execution_containers.clear();
                foreign.events = vec![resume];
                canonical.work_items.push(foreign);
            }
        }
        save_workspace_work_items_projection_to_path(&legacy.fixture.work_items_path, &canonical)
            .expect("seed target-local ambiguity");
        let state_before = legacy.fixture.state_bytes();
        let legacy_before = fs::read(&legacy.legacy_work_items_path).expect("legacy bytes");

        let error = resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &legacy.fixture.target.project_state_root,
            &legacy.fixture.target.work_event_root,
            &legacy.operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect_err("target-local ambiguity must reject the legacy fold");
        assert!(
            error.to_string().contains("ambiguous") || error.to_string().contains("conflicts"),
            "unexpected fold error for {label}: {error}"
        );
        assert_eq!(
            legacy.fixture.state_bytes(),
            state_before,
            "{label} changed current, canonical WorkItems, tracked events, or journal"
        );
        assert_eq!(
            fs::read(&legacy.legacy_work_items_path).expect("legacy after"),
            legacy_before,
            "{label} changed the legacy WorkItems source"
        );
        assert_eq!(
            workspace_state_external_commit_resolution_at(
                &legacy.fixture.current_path,
                &legacy.legacy_work_items_path,
                &legacy.operation_id,
            )
            .expect("read reconciliation state"),
            ExternalWorkspaceCommitResolution::Busy,
            "{label} must retain the reconciliation marker"
        );

        let current_marker = pending_workspace_state_transaction_path(&legacy.fixture.current_path);
        let pending: PendingWorkspaceStateTransaction =
            serde_json::from_slice(&fs::read(&current_marker).expect("read promoted marker"))
                .expect("parse promoted marker");
        assert_eq!(
            pending
                .external_commit
                .as_ref()
                .expect("external commit metadata")
                .reconciliation_work_items_path
                .as_deref(),
            Some(legacy.fixture.work_items_path.as_path()),
            "{label} must retain the canonical reconciliation obligation"
        );
        let marker_paths = pending_workspace_state_transaction_paths(&pending);
        let markers_before_retry = marker_paths
            .iter()
            .map(|path| t812_optional_file_bytes(path))
            .collect::<Vec<_>>();
        assert!(
            markers_before_retry.iter().all(Option::is_some),
            "{label} must retain every transaction marker copy"
        );

        resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &legacy.fixture.target.project_state_root,
            &legacy.fixture.target.work_event_root,
            &legacy.operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect_err("retry must continue to reject target-local ambiguity");
        assert_eq!(legacy.fixture.state_bytes(), state_before);
        assert_eq!(
            fs::read(&legacy.legacy_work_items_path).expect("legacy after retry"),
            legacy_before
        );
        assert_eq!(
            marker_paths
                .iter()
                .map(|path| t812_optional_file_bytes(path))
                .collect::<Vec<_>>(),
            markers_before_retry,
            "{label} retry changed the promoted marker set"
        );
    }
}

#[test]
fn legacy_external_resume_restores_missing_existing_target_from_precommit_snapshot() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let legacy = t812_prepare_legacy_external_resume(temp.path(), "missing-resume-target", None);

    let now = "2026-07-22T01:30:00Z".parse::<UtcTimestamp>().unwrap();
    let mut unrelated_start =
        WorkEvent::new(WorkEventKind::Start, "canonical-unrelated-resume-work", now);
    unrelated_start.title = Some("Existing canonical Work".to_string());
    let mut unrelated_only = WorkItemsProjection::empty(now);
    unrelated_only.apply_event(unrelated_start);
    save_workspace_work_items_projection_to_path(&legacy.fixture.work_items_path, &unrelated_only)
        .expect("remove legacy target from canonical WorkItems");

    assert_eq!(
        resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &legacy.fixture.target.project_state_root,
            &legacy.fixture.target.work_event_root,
            &legacy.operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("commit legacy Resume with a missing canonical target"),
        ExternalWorkspaceCommitResolution::Committed
    );
    let assert_converged = || {
        let canonical = load_workspace_work_items_from_path(&legacy.fixture.work_items_path)
            .expect("load canonical")
            .expect("canonical");
        assert!(canonical
            .work_items
            .iter()
            .any(|item| item.id == "canonical-unrelated-resume-work"));
        let target = canonical
            .work_items
            .iter()
            .find(|item| item.id == T812_TARGET_WORK_ID)
            .expect("pre-existing legacy target restored to canonical");
        assert!(target
            .events
            .iter()
            .any(|event| event.id == legacy.resume_event_id));
    };
    assert_converged();
    assert_eq!(
        t812_read_events(&legacy.fixture.events_path)
            .iter()
            .filter(|event| event.id == legacy.resume_event_id)
            .count(),
        1,
        "legacy Resume must publish exactly one tracked event"
    );

    save_workspace_work_items_projection_to_path(&legacy.fixture.work_items_path, &unrelated_only)
        .expect("simulate a pre-upgrade receipt without the resumed target");
    assert_eq!(
        resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &legacy.fixture.target.project_state_root,
            &legacy.fixture.target.work_event_root,
            &legacy.operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("receipt-only retry must recreate the resumed target"),
        ExternalWorkspaceCommitResolution::Committed
    );
    assert_converged();
    assert_eq!(
        t812_read_events(&legacy.fixture.events_path)
            .iter()
            .filter(|event| event.id == legacy.resume_event_id)
            .count(),
        1,
        "receipt-only Resume reconciliation must not duplicate the tracked event"
    );
}

#[test]
fn legacy_external_resume_cannot_self_authorize_a_target_missing_from_precommit_state() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let project_state_root = temp.path().join("workspace-home");
    let work_event_root = temp.path().join("worktree");
    fs::create_dir_all(&project_state_root).expect("project state root");
    init_test_git_repo(&work_event_root);
    let current_path = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let canonical_path = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let legacy_path = gwt_workspace_work_items_path_for_repo_path(&work_event_root);
    let events_path =
        repo_local_work_events_path_with_migration(&work_event_root).expect("tracked events path");
    let now = "2026-07-22T01:45:00Z".parse::<UtcTimestamp>().unwrap();
    let session_id = "legacy-orphan-resume-session";
    let target_work_id = "legacy-orphan-resume-target";
    let branch = "work/legacy-orphan-resume";
    let operation_id = "legacy-orphan-resume-operation";

    let mut current = WorkspaceProjection::default_for_project(&project_state_root);
    current.agents.push(WorkspaceAgentSummary {
        session_id: session_id.to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Idle,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(work_event_root.clone()),
        branch: Some(branch.to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now - time::Duration::seconds(1),
    });
    save_workspace_projection_to_path(&current_path, &current).expect("seed current authority");
    let empty = WorkItemsProjection::empty(now);
    save_workspace_work_items_projection_to_path(&canonical_path, &empty)
        .expect("seed empty canonical WorkItems");
    save_workspace_work_items_projection_to_path(&legacy_path, &empty)
        .expect("seed empty legacy WorkItems");

    let container = WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: Some(work_event_root.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };
    let prepared = transact_workspace_state_at_with_commit(
        &current_path,
        &legacy_path,
        &events_path,
        &project_state_root,
        operation_id,
        |projection, _, _| {
            assert!(projection.assign_agent(session_id, target_work_id, None, None, now));
            let mut resume = WorkEvent::new(WorkEventKind::Resume, target_work_id, now);
            resume.id = "legacy-orphan-resume-event".to_string();
            resume.owner = Some("Issue #3412".to_string());
            resume.status_category = Some(WorkspaceStatusCategory::Active);
            resume.agent_session_id = Some(session_id.to_string());
            resume.agent_id = Some("codex".to_string());
            resume.execution_container = Some(container.clone());
            Ok(((), vec![resume]))
        },
        || {
            Err(GwtError::Other(
                "simulated orphan Resume response loss".to_string(),
            ))
        },
    );
    assert!(prepared.is_err(), "legacy transaction must remain Prepared");
    let current_before = fs::read(&current_path).expect("current before");
    let canonical_before = fs::read(&canonical_path).expect("canonical before");
    let legacy_before = fs::read(&legacy_path).expect("legacy before");
    let events_before = t812_optional_file_bytes(&events_path);

    let error = resolve_legacy_workspace_state_external_commit_for_work_event_root(
        &project_state_root,
        &work_event_root,
        operation_id,
        ExternalWorkspaceCommitDecision::Commit,
    )
    .expect_err("Resume cannot prove the existence of its own missing target");
    assert!(
        error.to_string().contains("does not prove") || error.to_string().contains("missing"),
        "unexpected orphan Resume error: {error}"
    );
    assert_eq!(
        fs::read(&current_path).expect("current after"),
        current_before
    );
    assert_eq!(
        fs::read(&canonical_path).expect("canonical after"),
        canonical_before
    );
    assert_eq!(fs::read(&legacy_path).expect("legacy after"), legacy_before);
    assert_eq!(t812_optional_file_bytes(&events_path), events_before);
    assert_eq!(
        workspace_state_external_commit_resolution_at(&current_path, &legacy_path, operation_id)
            .expect("read reconciliation state"),
        ExternalWorkspaceCommitResolution::Busy
    );
}

#[test]
fn legacy_external_receipt_retry_restores_backfill_created_assigned_target() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let legacy_path = gwt_workspace_work_items_path_for_repo_path(&fixture.target.work_event_root);
    let now = "2026-07-22T01:15:00Z".parse::<UtcTimestamp>().unwrap();
    let mut backfill = WorkEvent::new(WorkEventKind::Backfill, T812_TARGET_WORK_ID, now);
    backfill.id = "legacy-backfill-genesis".to_string();
    backfill.title = Some(T812_TARGET_TITLE.to_string());
    backfill.owner = Some(T812_TARGET_OWNER.to_string());
    backfill.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some(T812_TARGET_BRANCH.to_string()),
        worktree_path: Some(fixture.target.work_event_root.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    let mut backfill_only = WorkItemsProjection::empty(now);
    backfill_only.apply_event(backfill);
    save_workspace_work_items_projection_to_path(&fixture.work_items_path, &backfill_only)
        .expect("seed canonical Backfill target");
    save_workspace_work_items_projection_to_path(&legacy_path, &backfill_only)
        .expect("seed legacy Backfill target");

    let operation_id = "legacy-backfill-resume-operation";
    let resume_event_id = "legacy-backfill-resume-event";
    let mut resume = WorkEvent::new(
        WorkEventKind::Resume,
        T812_TARGET_WORK_ID,
        now + time::Duration::seconds(1),
    );
    resume.id = resume_event_id.to_string();
    resume.owner = Some(T812_TARGET_OWNER.to_string());
    resume.status_category = Some(WorkspaceStatusCategory::Active);
    resume.agent_session_id = Some(T812_SESSION_ID.to_string());
    resume.agent_id = Some("codex".to_string());
    resume.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some(T812_TARGET_BRANCH.to_string()),
        worktree_path: Some(fixture.target.work_event_root.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    let prepared = transact_workspace_state_at_with_commit(
        &fixture.current_path,
        &legacy_path,
        &fixture.events_path,
        &fixture.target.project_state_root,
        operation_id,
        |_, _, _| Ok(((), vec![resume])),
        || {
            Err(GwtError::Other(
                "simulated Backfill Resume response loss".to_string(),
            ))
        },
    );
    assert!(prepared.is_err(), "legacy transaction must remain Prepared");
    assert_eq!(
        resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &fixture.target.project_state_root,
            &fixture.target.work_event_root,
            operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("commit Backfill-backed Resume"),
        ExternalWorkspaceCommitResolution::Committed
    );

    let unrelated = WorkEvent::new(
        WorkEventKind::Start,
        "canonical-unrelated-backfill-work",
        now,
    );
    let mut unrelated_only = WorkItemsProjection::empty(now);
    unrelated_only.apply_event(unrelated);
    save_workspace_work_items_projection_to_path(&fixture.work_items_path, &unrelated_only)
        .expect("remove Backfill-created target from canonical WorkItems");

    assert_eq!(
        resolve_legacy_workspace_state_external_commit_for_work_event_root(
            &fixture.target.project_state_root,
            &fixture.target.work_event_root,
            operation_id,
            ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("receipt-only retry must restore the assigned target"),
        ExternalWorkspaceCommitResolution::Committed
    );
    let canonical = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load canonical")
        .expect("canonical");
    let target = canonical
        .work_items
        .iter()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .expect("Backfill-created assigned target restored");
    assert!(target
        .events
        .iter()
        .any(|event| event.id == "legacy-backfill-genesis"));
    assert!(target
        .events
        .iter()
        .any(|event| event.id == resume_event_id));
    assert_eq!(
        t812_read_events(&fixture.events_path)
            .iter()
            .filter(|event| event.id == resume_event_id)
            .count(),
        1,
        "receipt-only reconciliation must not duplicate Resume"
    );

    let mut malformed = load_workspace_work_items_from_path(&legacy_path)
        .expect("load published legacy WorkItems")
        .expect("published legacy WorkItems");
    malformed
        .work_items
        .iter_mut()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .expect("legacy target")
        .events
        .iter_mut()
        .find(|event| event.id == "legacy-backfill-genesis")
        .expect("Backfill genesis")
        .work_item_id = "foreign-backfill-target".to_string();
    save_workspace_work_items_projection_to_path(&legacy_path, &malformed)
        .expect("seed malformed foreign Backfill proof");
    save_workspace_work_items_projection_to_path(&fixture.work_items_path, &unrelated_only)
        .expect("remove target before malformed receipt retry");
    let canonical_before = fs::read(&fixture.work_items_path).expect("canonical before rejection");

    let error = resolve_legacy_workspace_state_external_commit_for_work_event_root(
        &fixture.target.project_state_root,
        &fixture.target.work_event_root,
        operation_id,
        ExternalWorkspaceCommitDecision::Commit,
    )
    .expect_err("foreign Backfill cannot prove materialization of the assigned target");
    assert!(
        error.to_string().contains("conflicts"),
        "unexpected foreign Backfill proof error: {error}"
    );
    assert_eq!(
        fs::read(&fixture.work_items_path).expect("canonical after rejection"),
        canonical_before,
        "malformed receipt retry must not seed canonical WorkItems"
    );
}

#[test]
fn legacy_external_start_adds_missing_target_and_receipt_retry_recreates_it() {
    legacy_external_fresh_start_recovery(None);
}

#[test]
fn legacy_external_fresh_start_rejects_ancestor_event_id_collision() {
    legacy_external_fresh_start_recovery(Some("event-id"));
}

#[test]
fn legacy_external_fresh_start_rejects_ancestor_session_conflict() {
    legacy_external_fresh_start_recovery(Some("session"));
}

fn legacy_external_fresh_start_recovery(conflict: Option<&str>) {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let project_state_root = temp.path().join("workspace-home");
    let work_event_root = temp.path().join("worktree");
    fs::create_dir_all(&project_state_root).expect("project state root");
    init_test_git_repo(&work_event_root);
    let current_path = gwt_workspace_projection_path_for_repo_path(&project_state_root);
    let canonical_path = gwt_workspace_work_items_path_for_repo_path(&project_state_root);
    let legacy_path = gwt_workspace_work_items_path_for_repo_path(&work_event_root);
    let events_path =
        repo_local_work_events_path_with_migration(&work_event_root).expect("tracked events path");
    let now = "2026-07-22T02:00:00Z".parse::<UtcTimestamp>().unwrap();
    let session_id = "legacy-fresh-session";
    let target_event_id = "legacy-fresh-start-event";
    let branch = "work/legacy-fresh-target";
    let operation_id = "legacy-fresh-start-operation";
    let predecessor_id = canonical_work_id(&work_event_root, Some(branch), None).unwrap();
    let occupied_id = successor_work_id(&predecessor_id);
    let second_occupied_id = successor_work_id(&occupied_id);
    let target_work_id = successor_work_id(&second_occupied_id);
    let historical_session = "legacy-historical-session";
    let container = WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: Some(work_event_root.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };

    let mut current = WorkspaceProjection::default_for_project(&project_state_root);
    current.id = occupied_id.clone();
    current.agents.push(WorkspaceAgentSummary {
        session_id: session_id.to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Idle,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(work_event_root.clone()),
        branch: Some(branch.to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now - time::Duration::seconds(1),
    });
    save_workspace_projection_to_path(&current_path, &current).expect("seed current authority");

    let mut unrelated_start = WorkEvent::new(
        WorkEventKind::Start,
        "canonical-unrelated-work",
        now - time::Duration::seconds(1),
    );
    unrelated_start.title = Some("Existing canonical Work".to_string());
    let mut unrelated_only = WorkItemsProjection::empty(unrelated_start.updated_at);
    unrelated_only.apply_event(unrelated_start);
    let mut source_before = unrelated_only.clone();
    let mut predecessor = WorkEvent::new(
        WorkEventKind::Start,
        &predecessor_id,
        now - time::Duration::seconds(3),
    );
    predecessor.id = "legacy-predecessor-start-event".into();
    predecessor.agent_session_id = Some(historical_session.into());
    predecessor.agent_id = Some("codex".into());
    predecessor.owner = Some("Issue #3412".into());
    predecessor.execution_container = Some(container.clone());
    source_before.apply_event(predecessor);
    source_before.apply_event(WorkEvent::new(
        WorkEventKind::Done,
        &predecessor_id,
        now - time::Duration::seconds(2),
    ));
    let terminal_parent_seed = source_before.clone();
    let mut before_launch = source_before;
    let mut occupied = WorkEvent::new(
        WorkEventKind::Backfill,
        &occupied_id,
        now - time::Duration::seconds(1),
    );
    occupied.owner = Some("Issue #3412".into());
    occupied.execution_container = Some(container.clone());
    before_launch.apply_event(occupied);
    let mut second_occupied = WorkEvent::new(
        WorkEventKind::Backfill,
        &second_occupied_id,
        now - time::Duration::seconds(1),
    );
    second_occupied.owner = Some("Issue #3412".into());
    second_occupied.execution_container = Some(container.clone());
    before_launch.apply_event(second_occupied);
    save_workspace_work_items_projection_to_path(&canonical_path, &unrelated_only).unwrap();
    save_workspace_work_items_projection_to_path(&legacy_path, &before_launch).unwrap();
    let mut audit = WorkEvent::new(WorkEventKind::Discard, &occupied_id, now);
    audit.id = format!("superseded-{occupied_id}");
    audit.related_work_item_id = Some(predecessor_id.clone());
    audit.execution_container = Some(container.clone());
    audit.bind_successor_supersession_identity().unwrap();
    let mut second_audit = WorkEvent::new(WorkEventKind::Discard, &second_occupied_id, now);
    second_audit.id = format!("superseded-{second_occupied_id}");
    second_audit.related_work_item_id = Some(occupied_id.clone());
    second_audit.execution_container = Some(container.clone());
    second_audit.bind_successor_supersession_identity().unwrap();
    let (_, mut pending) =
        with_workspace_current_and_work_items_lock(&current_path, &legacy_path, || {
            build_workspace_state_transaction_locked(
                &current_path,
                &legacy_path,
                &events_path,
                &project_state_root,
                true,
                |projection, _, _| {
                    assert!(projection.assign_agent(session_id, &target_work_id, None, None, now));
                    let mut start = WorkEvent::new(WorkEventKind::Start, &target_work_id, now);
                    start.id = target_event_id.to_string();
                    start.title = Some("Legacy fresh target".to_string());
                    start.owner = Some("Issue #3412".to_string());
                    start.status_category = Some(WorkspaceStatusCategory::Active);
                    start.agent_session_id = Some(session_id.to_string());
                    start.agent_id = Some("codex".to_string());
                    start.execution_container = Some(container.clone());
                    start.related_work_item_id = Some(second_occupied_id.clone());
                    Ok(((), vec![audit.clone(), second_audit.clone(), start]))
                },
            )
        })
        .expect("stage the authenticated producer's same-time supersession batch");
    pending.external_commit = Some(ExternalWorkspaceCommit {
        operation_id: operation_id.into(),
        phase: ExternalWorkspaceCommitPhase::Prepared,
        reconciliation_work_items_path: None,
    });
    write_new_workspace_state_transaction_markers(&pending).unwrap();
    persist_external_workspace_commit_receipt(
        &current_path,
        &legacy_path,
        operation_id,
        &pending,
        ExternalWorkspaceCommitResolution::Committed,
    )
    .unwrap();
    // A crash after durable Commit and promotion retains the exact markers.
    let external = pending.external_commit.as_mut().unwrap();
    external.phase = ExternalWorkspaceCommitPhase::Committed;
    external.reconciliation_work_items_path = Some(canonical_path.clone());
    write_workspace_state_transaction_markers(&pending, true).unwrap();
    let recovery = inspect_workspace_state_external_commit_recovery_for_work_event_root(
        &project_state_root,
        &work_event_root,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        recovery.resolution,
        Some(ExternalWorkspaceCommitResolution::Committed)
    );
    if let Some(conflict) = conflict {
        let mut canonical = unrelated_only.clone();
        match conflict {
            "event-id" => {
                canonical.work_items[0].events[0].id = "legacy-predecessor-start-event".into();
            }
            "session" => {
                let mut foreign = WorkEvent::new(
                    WorkEventKind::Update,
                    "canonical-unrelated-work",
                    now - time::Duration::seconds(1),
                );
                foreign.agent_session_id = Some(historical_session.into());
                foreign.agent_id = Some("codex".into());
                foreign.execution_container = Some(WorkspaceExecutionContainerRef {
                    branch: Some("work/foreign-history".into()),
                    worktree_path: Some(temp.path().join("foreign-worktree")),
                    ..container.clone()
                });
                canonical.apply_event(foreign);
            }
            _ => unreachable!(),
        }
        save_workspace_work_items_projection_to_path(&canonical_path, &canonical).unwrap();
        let canonical_before = fs::read(&canonical_path).unwrap();
        let legacy_before = fs::read(&legacy_path).unwrap();
        let current_before = fs::read(&current_path).unwrap();
        let receipt_path =
            external_workspace_commit_receipt_path(&current_path, &legacy_path, operation_id);
        let receipt_before = fs::read(&receipt_path).unwrap();
        let marker_paths = pending_workspace_state_transaction_paths(&pending);
        let markers_before = marker_paths
            .iter()
            .map(|path| fs::read(path).unwrap())
            .collect::<Vec<_>>();
        resolve_workspace_state_external_commit_recovery(&recovery)
            .expect_err("snapshot insertion must reject conflicting canonical authority");
        assert_eq!(fs::read(&canonical_path).unwrap(), canonical_before);
        assert_eq!(fs::read(&legacy_path).unwrap(), legacy_before);
        assert_eq!(fs::read(&current_path).unwrap(), current_before);
        assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
        assert_eq!(
            marker_paths
                .iter()
                .map(|path| fs::read(path).unwrap())
                .collect::<Vec<_>>(),
            markers_before
        );
        return;
    }
    assert_eq!(
        resolve_workspace_state_external_commit_recovery(&recovery)
            .expect("commit legacy supersession and fresh Start"),
        ExternalWorkspaceCommitResolution::Committed
    );
    let assert_converged = || {
        let canonical = load_workspace_work_items_from_path(&canonical_path)
            .expect("load canonical")
            .expect("canonical");
        assert!(canonical
            .work_items
            .iter()
            .any(|item| item.id == "canonical-unrelated-work"));
        let target = canonical
            .work_items
            .iter()
            .find(|item| item.id == target_work_id)
            .expect("fresh target added to canonical");
        assert!(target
            .events
            .iter()
            .any(|event| event.id == target_event_id));
        let retired = canonical
            .work_items
            .iter()
            .find(|item| item.id == occupied_id)
            .unwrap();
        assert!(retired.is_terminal());
        assert!(retired.events.iter().any(|event| event == &audit));
        assert!(!retired
            .agents
            .iter()
            .any(|agent| agent.session_id == session_id));
        let second_retired = canonical
            .work_items
            .iter()
            .find(|item| item.id == second_occupied_id)
            .unwrap();
        assert!(second_retired.is_terminal());
        assert!(second_retired
            .events
            .iter()
            .any(|event| event == &second_audit));
        assert_eq!(
            current_work_id_for_launch(
                &canonical,
                &work_event_root,
                Some(branch),
                Some(&work_event_root),
                Some("Issue #3412"),
            )
            .unwrap(),
            Some(target_work_id.clone()),
            "partial migration must preserve usable canonical successor selection"
        );
    };
    assert_converged();
    assert_eq!(
        t812_read_events(&events_path)
            .iter()
            .filter(|event| event.id == target_event_id)
            .count(),
        1,
        "legacy Start must publish exactly one tracked event"
    );

    let mut conflicted = load_workspace_work_items_from_path(&canonical_path)
        .unwrap()
        .unwrap();
    conflicted
        .work_items
        .iter_mut()
        .find(|item| item.id == occupied_id)
        .unwrap()
        .related_work_item_ids
        .push("foreign-parent".into());
    save_workspace_work_items_projection_to_path(&canonical_path, &conflicted).unwrap();
    let conflict_before = fs::read(&canonical_path).unwrap();
    assert!(
        resolve_workspace_state_external_commit_recovery(&recovery).is_err(),
        "receipt retry must reject contradictory structural lineage"
    );
    assert_eq!(fs::read(&canonical_path).unwrap(), conflict_before);
    save_workspace_work_items_projection_to_path(&canonical_path, &terminal_parent_seed)
        .expect("simulate a receipt with only the canonical terminal predecessor");
    resolve_workspace_state_external_commit_recovery(&recovery)
        .expect("same-time receipt retry must retire ancestors before attaching the new Session");
    assert_converged();
    save_workspace_work_items_projection_to_path(&canonical_path, &unrelated_only)
        .expect("simulate a pre-upgrade receipt without canonical target");
    assert_eq!(
        resolve_workspace_state_external_commit_recovery(&recovery)
            .expect("receipt-only retry must recreate canonical target"),
        ExternalWorkspaceCommitResolution::Committed
    );
    assert_converged();
    assert_eq!(
        t812_read_events(&events_path)
            .iter()
            .filter(|event| event.id == target_event_id)
            .count(),
        1,
        "receipt-only reconciliation must not duplicate the tracked event"
    );
    assert_eq!(
        t812_read_events(&events_path)
            .iter()
            .filter(|event| event.id == audit.id)
            .count(),
        1,
        "receipt-only reconciliation must retain one structural audit"
    );
}

#[test]
fn split_root_terminal_events_use_project_state_close_ledger() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    let strict = t812_seed_session_bound_fixture(&temp.path().join("strict"));
    let strict_target = SessionBoundWorkspaceTerminalTarget {
        project_state_root: strict.target.project_state_root.clone(),
        work_event_root: strict.target.work_event_root.clone(),
        session_id: strict.target.session_id.clone(),
        branch_identity: strict.target.branch_identity.clone(),
        worktree_identity: strict.target.worktree_identity.clone(),
        owner: strict.target.owner.clone(),
        agent_id: strict.target.agent_id.clone(),
    };
    assert_eq!(
        emit_workspace_terminal_event_for_resolved_work_target_with_provenance(
            &strict_target,
            WorkCloseKind::Done,
            UtcTimestamp::now(),
            WorkTerminalProvenance {
                source_operation: "execution.complete".to_string(),
                authority_class: WorkAuthorityClass::PrimaryAgent,
                execution_generation: Some("generation-1".to_string()),
            },
            |_, _| Ok(()),
        )
        .expect("strict split-root terminal event"),
        WorkspaceTerminalEventOutcome::Emitted
    );
    let terminal_events = t812_read_events(&gwt_workspace_work_events_closed_path_for_repo_path(
        &strict.target.project_state_root,
    ));
    let terminal = terminal_events.last().expect("terminal event");
    assert_eq!(
        terminal.source_operation.as_deref(),
        Some("execution.complete")
    );
    assert_eq!(
        terminal.authority_class,
        Some(WorkAuthorityClass::PrimaryAgent)
    );
    assert_eq!(
        terminal.execution_generation.as_deref(),
        Some("generation-1")
    );
    assert!(
        gwt_workspace_work_events_closed_path_for_repo_path(&strict.target.project_state_root)
            .is_file()
    );
    assert!(
        !gwt_workspace_work_events_closed_path_for_repo_path(&strict.target.work_event_root)
            .exists(),
        "exact event worktree must not gain a machine-local close ledger"
    );

    let wrapper = t812_seed_session_bound_fixture(&temp.path().join("wrapper"));
    assert_eq!(
        emit_workspace_terminal_event_for_session_with_provenance(
            &wrapper.target.project_state_root,
            &wrapper.target.session_id,
            &wrapper.target.work_id,
            WorkCloseKind::Done,
            UtcTimestamp::now(),
            WorkTerminalProvenance {
                source_operation: "build.complete".into(),
                authority_class: WorkAuthorityClass::TrustedHost,
                execution_generation: None,
            },
        )
        .expect("wrapper split-root terminal event"),
        WorkspaceTerminalEventOutcome::Emitted
    );
    assert!(gwt_workspace_work_events_closed_path_for_repo_path(
        &wrapper.target.project_state_root
    )
    .is_file());
    assert!(
        !gwt_workspace_work_events_closed_path_for_repo_path(&wrapper.target.work_event_root)
            .exists(),
        "wrapper must keep the close ledger with repo-global WorkItems"
    );
    let legacy_events = t812_read_events(&gwt_workspace_work_events_closed_path_for_repo_path(
        &wrapper.target.project_state_root,
    ));
    assert_eq!(
        legacy_events.last().unwrap().source_operation.as_deref(),
        Some("build.complete")
    );
}

#[test]
fn exact_terminal_compatibility_preserves_split_root_legacy_terminal_bytes() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let target = SessionBoundWorkspaceTerminalTarget {
        project_state_root: fixture.target.project_state_root.clone(),
        work_event_root: fixture.target.work_event_root.clone(),
        session_id: fixture.target.session_id.clone(),
        branch_identity: fixture.target.branch_identity.clone(),
        worktree_identity: fixture.target.worktree_identity.clone(),
        owner: fixture.target.owner.clone(),
        agent_id: fixture.target.agent_id.clone(),
    };

    let legacy_work_items_path =
        gwt_workspace_work_items_path_for_repo_path(&target.work_event_root);
    let legacy_close_path =
        gwt_workspace_work_events_closed_path_for_repo_path(&target.work_event_root);
    let mut legacy = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load canonical WorkItems")
        .expect("canonical WorkItems");
    let mut legacy_discard = WorkEvent::new(
        WorkEventKind::Discard,
        T812_TARGET_WORK_ID,
        "2026-07-22T01:01:00Z".parse::<UtcTimestamp>().unwrap(),
    );
    legacy_discard.agent_session_id = Some(T812_SESSION_ID.to_string());
    assert_eq!(
        legacy.apply_event(legacy_discard.clone()),
        WorkEventApplyOutcome::Applied
    );
    save_workspace_work_items_projection_to_path(&legacy_work_items_path, &legacy)
        .expect("seed stale legacy WorkItems");
    fs::create_dir_all(legacy_close_path.parent().expect("legacy close parent"))
        .expect("create legacy close parent");
    fs::write(
        &legacy_close_path,
        format!(
            "{}\n",
            serde_json::to_string(&legacy_discard).expect("serialize legacy close")
        ),
    )
    .expect("seed stale legacy close ledger");
    let legacy_before = [
        fs::read(&legacy_work_items_path).expect("read legacy WorkItems before"),
        fs::read(&legacy_close_path).expect("read legacy close before"),
    ];

    assert_eq!(
        emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::EmitIfNeeded,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        )
        .expect("close the exact canonical Work"),
        WorkspaceTerminalEventOutcome::Emitted
    );
    assert_eq!(
        [
            fs::read(&legacy_work_items_path).expect("read legacy WorkItems after"),
            fs::read(&legacy_close_path).expect("read legacy close after"),
        ],
        legacy_before,
        "exact compatibility must preserve the stale linked-worktree authority bytes"
    );
    let canonical = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load canonical WorkItems after close")
        .expect("canonical WorkItems after close");
    let canonical_work = canonical
        .work_items
        .iter()
        .find(|work| work.id == T812_TARGET_WORK_ID)
        .expect("canonical exact Work");
    assert_eq!(
        canonical_work.status_category,
        WorkspaceStatusCategory::Done
    );
    assert!(!canonical_work.discarded);
}

#[test]
fn exact_terminal_confirmation_accepts_unassigned_done_without_writes() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let target = SessionBoundWorkspaceTerminalTarget {
        project_state_root: fixture.target.project_state_root.clone(),
        work_event_root: fixture.target.work_event_root.clone(),
        session_id: fixture.target.session_id.clone(),
        branch_identity: fixture.target.branch_identity.clone(),
        worktree_identity: fixture.target.worktree_identity.clone(),
        owner: fixture.target.owner.clone(),
        agent_id: fixture.target.agent_id.clone(),
    };
    emit_workspace_terminal_event_for_exact_resolved_work_target(
        &target,
        T812_TARGET_WORK_ID,
        WorkCloseKind::Done,
        ExactWorkspaceTerminalPolicy::EmitIfNeeded,
        UtcTimestamp::now(),
        |_, _| Ok(()),
    )
    .expect("seed canonical Done Work");
    let mut current = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current")
        .expect("current");
    let agent = current
        .latest_agent_for_session_mut(T812_SESSION_ID)
        .expect("canonical Session");
    agent.affiliation_status = WorkspaceAgentAffiliationStatus::Unassigned;
    agent.workspace_id = None;
    save_workspace_projection_to_path(&fixture.current_path, &current)
        .expect("save Unassigned Session");
    let close_path =
        gwt_workspace_work_events_closed_path_for_repo_path(&target.project_state_root);
    let state_before = fixture.state_bytes();
    let close_before = fs::read(&close_path).expect("snapshot close ledger");

    assert_eq!(
        emit_workspace_terminal_event_for_resolved_work_target(
            &target,
            WorkCloseKind::Done,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        )
        .expect("ordinary terminalization keeps Unassigned as NoTarget"),
        WorkspaceTerminalEventOutcome::NoTarget
    );
    assert!(
        emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::EmitIfNeeded,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        )
        .is_err()
    );
    assert_eq!(
        emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::ConfirmOnly,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        )
        .expect("confirm exact Done Work after Session became Unassigned"),
        WorkspaceTerminalEventOutcome::AlreadyMatching
    );
    assert_eq!(fixture.state_bytes(), state_before);
    assert_eq!(
        fs::read(&close_path).expect("read preserved close ledger"),
        close_before
    );

    current
        .latest_agent_for_session_mut(T812_SESSION_ID)
        .expect("canonical Session")
        .workspace_id = Some(T812_TARGET_WORK_ID.to_string());
    save_workspace_projection_to_path(&fixture.current_path, &current)
        .expect("save contradictory Unassigned Session");
    let state_before = fixture.state_bytes();
    assert!(
        emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::ConfirmOnly,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        )
        .is_err()
    );
    assert_eq!(fixture.state_bytes(), state_before);

    let agent = current
        .latest_agent_for_session_mut(T812_SESSION_ID)
        .expect("canonical Session");
    agent.workspace_id = None;
    let duplicate = agent.clone();
    current.agents.push(duplicate);
    save_workspace_projection_to_path(&fixture.current_path, &current)
        .expect("save duplicate Unassigned Session");
    let state_before = fixture.state_bytes();
    assert!(
        emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::ConfirmOnly,
            UtcTimestamp::now(),
            |_, _| Ok(()),
        )
        .is_err()
    );
    assert_eq!(fixture.state_bytes(), state_before);
    assert_eq!(
        fs::read(&close_path).expect("read preserved close ledger after refusals"),
        close_before
    );
}

#[test]
fn exact_terminal_confirmation_rejects_unprojected_or_unsupported_close_ledger() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");

    for label in [
        "unprojected",
        "same-id-wrong-terminal",
        "unknown-kind",
        "additive-field",
        "partial-tail",
    ] {
        let fixture = t812_seed_session_bound_fixture(&temp.path().join(label));
        let target = SessionBoundWorkspaceTerminalTarget {
            project_state_root: fixture.target.project_state_root.clone(),
            work_event_root: fixture.target.work_event_root.clone(),
            session_id: fixture.target.session_id.clone(),
            branch_identity: fixture.target.branch_identity.clone(),
            worktree_identity: fixture.target.worktree_identity.clone(),
            owner: fixture.target.owner.clone(),
            agent_id: fixture.target.agent_id.clone(),
        };
        assert_eq!(
            emit_workspace_terminal_event_for_exact_resolved_work_target(
                &target,
                T812_TARGET_WORK_ID,
                WorkCloseKind::Done,
                ExactWorkspaceTerminalPolicy::EmitIfNeeded,
                "2026-07-22T02:00:00Z".parse::<UtcTimestamp>().unwrap(),
                |_, _| Ok(()),
            )
            .expect("seed canonical terminal"),
            WorkspaceTerminalEventOutcome::Emitted
        );

        let close_path =
            gwt_workspace_work_events_closed_path_for_repo_path(&target.project_state_root);
        let extra = match label {
            "unprojected" => {
                let mut event = WorkEvent::new(
                    WorkEventKind::Update,
                    T812_TARGET_WORK_ID,
                    "2026-07-22T02:01:00Z".parse::<UtcTimestamp>().unwrap(),
                );
                event.id = "event-unprojected-close-ledger".to_string();
                format!(
                    "{}\n",
                    serde_json::to_string(&event).expect("serialize unprojected event")
                )
            }
            "same-id-wrong-terminal" => {
                let mut event: WorkEvent = serde_json::from_str(
                    fs::read_to_string(&close_path)
                        .expect("read canonical close ledger")
                        .lines()
                        .next()
                        .expect("canonical close event"),
                )
                .expect("decode canonical close event");
                event.kind = WorkEventKind::Discard;
                event.status_category = None;
                format!(
                    "{}\n",
                    serde_json::to_string(&event).expect("serialize divergent close event")
                )
            }
            "unknown-kind" => concat!(
                r#"{"id":"event-future-close","work_item_id":"work-session-bound-target","kind":"correction","updated_at":"2026-07-22T02:01:00Z"}"#,
                "\n"
            )
            .to_string(),
            "additive-field" => concat!(
                r#"{"id":"event-additive-close","work_item_id":"work-session-bound-target","kind":"done","future_event_field":true,"updated_at":"2026-07-22T02:01:00Z"}"#,
                "\n"
            )
            .to_string(),
            "partial-tail" => r#"{"id":"event-partial-close""#.to_string(),
            _ => unreachable!(),
        };
        let mut close_bytes = fs::read(&close_path).expect("read canonical close ledger");
        close_bytes.extend_from_slice(extra.as_bytes());
        fs::write(&close_path, close_bytes).expect("seed close ledger drift");
        let state_before = fixture.state_bytes();
        let close_before = fs::read(&close_path).expect("snapshot close ledger drift");

        let error = emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::ConfirmOnly,
            "2026-07-22T03:00:00Z".parse::<UtcTimestamp>().unwrap(),
            |_, _| Ok(()),
        )
        .expect_err("close ledger drift must fail closed");

        assert!(
            error.to_string().contains(match label {
                "unprojected" => "unprojected machine-local close event",
                "same-id-wrong-terminal" => "divergent machine-local close event",
                _ => "machine-local close event json",
            }),
            "unexpected {label} diagnostic: {error}"
        );
        assert_eq!(
            fixture.state_bytes(),
            state_before,
            "{label} confirm-only readback changed canonical Work state"
        );
        assert_eq!(
            fs::read(&close_path).expect("read preserved close ledger"),
            close_before,
            "{label} confirm-only readback changed the close ledger"
        );
    }
}

#[test]
fn exact_terminal_confirmation_accepts_repaired_identity_and_unrelated_legacy_close() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let target = SessionBoundWorkspaceTerminalTarget {
        project_state_root: fixture.target.project_state_root.clone(),
        work_event_root: fixture.target.work_event_root.clone(),
        session_id: fixture.target.session_id.clone(),
        branch_identity: fixture.target.branch_identity.clone(),
        worktree_identity: fixture.target.worktree_identity.clone(),
        owner: fixture.target.owner.clone(),
        agent_id: fixture.target.agent_id.clone(),
    };
    assert_eq!(
        emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::EmitIfNeeded,
            "2026-07-22T02:00:00Z".parse::<UtcTimestamp>().unwrap(),
            |_, _| Ok(()),
        )
        .expect("seed canonical terminal"),
        WorkspaceTerminalEventOutcome::Emitted
    );

    let close_path =
        gwt_workspace_work_events_closed_path_for_repo_path(&target.project_state_root);
    let mut durable_event: WorkEvent = serde_json::from_str(
        fs::read_to_string(&close_path)
            .expect("read close ledger")
            .lines()
            .next()
            .expect("close event"),
    )
    .expect("decode close event");
    durable_event.work_item_id = "legacy-mega-item".to_string();
    durable_event.title = Some("legacy shared title".to_string());
    durable_event.owner = Some("SPEC-legacy-owner".to_string());
    let mut unrelated_legacy_close = WorkEvent::new(
        WorkEventKind::Done,
        "legacy-mega-item",
        "2026-07-22T01:30:00Z".parse::<UtcTimestamp>().unwrap(),
    );
    unrelated_legacy_close.id = "event-dropped-legacy-close".to_string();
    unrelated_legacy_close.status_category = Some(WorkspaceStatusCategory::Done);
    fs::write(
        &close_path,
        format!(
            "{}\n{}\n",
            serde_json::to_string(&durable_event).expect("serialize legacy close event"),
            serde_json::to_string(&unrelated_legacy_close)
                .expect("serialize dropped legacy close event")
        ),
    )
    .expect("seed pre-repair close payload");
    let state_before = fixture.state_bytes();
    let close_before = fs::read(&close_path).expect("snapshot pre-repair close payload");

    assert_eq!(
        emit_workspace_terminal_event_for_exact_resolved_work_target(
            &target,
            T812_TARGET_WORK_ID,
            WorkCloseKind::Done,
            ExactWorkspaceTerminalPolicy::ConfirmOnly,
            "2026-07-22T03:00:00Z".parse::<UtcTimestamp>().unwrap(),
            |_, _| Ok(()),
        )
        .expect("confirm repaired canonical terminal"),
        WorkspaceTerminalEventOutcome::AlreadyMatching
    );
    assert_eq!(fixture.state_bytes(), state_before);
    assert_eq!(
        fs::read(&close_path).expect("read preserved pre-repair close payload"),
        close_before
    );
}

#[test]
fn session_bound_update_copies_matching_current_pr_metadata() {
    assert_session_bound_pr_metadata("matching", true, true, false, true);
}

#[test]
fn session_bound_update_does_not_copy_foreign_container_pr_metadata() {
    assert_session_bound_pr_metadata("foreign-branch", false, true, false, false);
    assert_session_bound_pr_metadata("foreign-path", true, false, false, false);
}

#[test]
fn session_bound_update_preserves_existing_pr_metadata_without_current_metadata() {
    assert_session_bound_pr_metadata("existing", true, true, true, false);
}

fn assert_session_bound_pr_metadata(
    label: &str,
    same_branch: bool,
    same_path: bool,
    existing_metadata: bool,
    expect_copy: bool,
) {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(&temp.path().join(label));
    let mut current = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current")
        .expect("current");
    current.git_details = Some(GitDetails {
        branch: Some(if same_branch {
            T812_TARGET_BRANCH.to_string()
        } else {
            "work/foreign-pr".to_string()
        }),
        worktree_path: Some(if same_path {
            fixture.target.worktree_identity.clone()
        } else {
            temp.path().join("foreign-worktree")
        }),
        base_branch: None,
        pr_number: (!existing_metadata).then_some(3697),
        pr_url: (!existing_metadata)
            .then(|| "https://github.com/akiojin/gwt/pull/3697".to_string()),
        pr_state: (!existing_metadata).then(|| "OPEN".to_string()),
        pr_created_at: None,
        created_by_start_work: true,
        created_at: UtcTimestamp::now(),
    });
    save_workspace_projection_to_path(&fixture.current_path, &current).expect("save PR details");
    if existing_metadata {
        let mut work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
            .expect("load target")
            .expect("target");
        let container = &mut work_items.work_items[0].execution_containers[0];
        container.pr_number = Some(3697);
        container.pr_url = Some("https://github.com/akiojin/gwt/pull/3697".to_string());
        container.pr_state = Some("OPEN".to_string());
        save_workspace_work_items_projection_to_path(&fixture.work_items_path, &work_items)
            .expect("save existing PR metadata");
    }

    t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: Some("PR status checked".to_string()),
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("session-bound update");

    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load updated Work")
        .expect("updated Work");
    let item = work_items
        .work_items
        .iter()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .expect("target Work");
    let event = item.events.last().expect("update event");
    assert_eq!(event.kind, WorkEventKind::Update);
    let expected = expect_copy || existing_metadata;
    for container in [
        event.execution_container.as_ref().expect("event container"),
        &item.execution_containers[0],
    ] {
        assert_eq!(container.branch.as_deref(), Some(T812_TARGET_BRANCH));
        assert_eq!(
            container.worktree_path.as_deref(),
            Some(fixture.target.worktree_identity.as_path())
        );
        assert_eq!(container.pr_number, expected.then_some(3697), "{label}");
        assert_eq!(
            container.pr_url.as_deref(),
            expected.then_some("https://github.com/akiojin/gwt/pull/3697"),
            "{label}"
        );
        assert_eq!(
            container.pr_state.as_deref(),
            expected.then_some("OPEN"),
            "{label}"
        );
    }
}

#[test]
fn session_bound_sparse_update_does_not_inherit_foreign_shared_current_fields() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());

    t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: Some("Run target-only verification".to_string()),
            summary: None,
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("valid Session-bound sparse update");

    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load Work projection")
        .expect("Work projection");
    let target = work_items
        .work_items
        .iter()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .expect("target Work");
    let event = target.events.last().expect("sparse Work event");
    assert_eq!(event.work_item_id, T812_TARGET_WORK_ID);
    assert_eq!(event.kind, WorkEventKind::Update);
    assert_eq!(event.title, None, "omitted title must remain sparse");
    assert_eq!(
        event.intent, None,
        "foreign shared-current summary must not become target intent"
    );
    assert_eq!(event.summary, None, "omitted summary must remain sparse");
    assert_eq!(
        event.progress_summary, None,
        "omitted progress must remain sparse"
    );
    assert_eq!(
        event.status_category, None,
        "omitted status must remain sparse"
    );
    assert_eq!(
        event.owner.as_deref(),
        Some(T812_TARGET_OWNER),
        "owner is target-owned identity, never shared-current metadata"
    );
    assert_eq!(
        event.next_action.as_deref(),
        Some("Run target-only verification")
    );
    assert_eq!(event.agent_session_id.as_deref(), Some(T812_SESSION_ID));
    assert_eq!(
        event
            .execution_container
            .as_ref()
            .and_then(|container| container.branch.as_deref()),
        Some(T812_TARGET_BRANCH)
    );

    assert_eq!(target.title, T812_TARGET_TITLE);
    assert_eq!(target.intent.as_deref(), Some(T812_TARGET_INTENT));
    assert_eq!(target.summary.as_deref(), Some(T812_TARGET_SUMMARY));
    assert_eq!(
        target.progress_summary.as_deref(),
        Some(T812_TARGET_PROGRESS)
    );
    assert_eq!(target.status_category, WorkspaceStatusCategory::Idle);
    assert_eq!(target.owner.as_deref(), Some(T812_TARGET_OWNER));
}

#[test]
fn session_bound_foreign_terminal_update_never_enters_legacy_current_journal() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let journal_before = fs::read(&fixture.journal_path).expect("snapshot current journal");

    t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("Target Work is complete".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("valid foreign-target terminal update");

    let persisted = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load updated target Work")
        .expect("updated target Work projection");
    assert!(
        persisted
            .work_items
            .iter()
            .find(|item| item.id == T812_TARGET_WORK_ID)
            .expect("target Work")
            .is_terminal(),
        "skipping the legacy journal must not skip the target Work mutation"
    );
    let target_event = persisted
        .work_items
        .iter()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .and_then(|item| item.events.last())
        .expect("target terminal event");
    assert_eq!(target_event.work_item_id, T812_TARGET_WORK_ID);
    assert_eq!(target_event.kind, WorkEventKind::Done);

    fs::remove_file(&fixture.work_items_path).expect("simulate lost works projection");
    let synthesized = load_or_synthesize_workspace_work_items_from_paths(
        &fixture.work_items_path,
        &fixture.current_path,
        &fixture.journal_path,
        &fixture.target.project_state_root,
    )
    .expect("synthesize current Work from legacy state");
    let replayed =
        crate::work_events_intake::refold_work_events_projection(&synthesized, Vec::new())
            .expect("refold synthesized legacy events");
    let current = replayed
        .work_items
        .iter()
        .find(|item| item.id == "work-foreign-shared-current")
        .expect("shared current Work");

    assert_eq!(
        current.status_category,
        WorkspaceStatusCategory::Blocked,
        "a foreign target Done must not replay onto the shared current Work"
    );
    assert!(!current.is_terminal());
    assert_eq!(
        fs::read(&fixture.journal_path).expect("read preserved current journal"),
        journal_before,
        "the identity-less legacy journal must contain only shared-current updates"
    );
}

#[test]
fn session_bound_foreign_current_agent_refresh_advances_projection_timestamp() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let before = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load shared current before update")
        .expect("shared current before update");

    t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: Some("Verify the target Work only".to_string()),
            agent_title_summary: None,
        },
    )
    .expect("valid Session-bound Agent refresh");

    let after = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load shared current after update")
        .expect("shared current after update");
    let agent = after
        .latest_agent_for_session(T812_SESSION_ID)
        .expect("target Session Agent row");

    assert_eq!(
        agent.current_focus.as_deref(),
        Some("Verify the target Work only")
    );
    assert_eq!(
        after.updated_at, agent.updated_at,
        "a persisted Agent refresh must advance the parent projection timestamp"
    );
    assert!(
        after.updated_at > before.updated_at,
        "the parent projection timestamp must make the Agent refresh observable"
    );
    assert_eq!(after.id, before.id);
    assert_eq!(after.title, before.title);
    assert_eq!(after.status_category, before.status_category);
    assert_eq!(after.owner, before.owner);
}

#[test]
fn session_bound_update_rejects_explicit_owner_conflict_without_mutation() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let before = fixture.state_bytes();

    let result = t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: Some("SPEC-conflicting-explicit-owner".to_string()),
            next_action: None,
            summary: Some("must not commit".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    );
    let after = fixture.state_bytes();

    t812_assert_rejected_without_mutation(&result, &before, &after, "explicit owner conflict");
}

/// Issue #4443: a Work item routinely carries execution containers recorded on
/// another host, and those paths do not resolve here. Treating an absent path
/// as an I/O failure aborted the whole Session-bound transaction before
/// `revalidate` ever ran, which reached the agent as a `transaction_conflict`
/// that no retry, `workspace.ensure`, or `execution.continue` could clear.
#[test]
fn session_bound_update_ignores_execution_container_recorded_on_another_host() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());

    let foreign_worktree = temp.path().join("another-host").join("work").join("target");
    assert!(
        !foreign_worktree.exists(),
        "precondition: the other host's worktree does not exist here"
    );
    let mut work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems projection");
    work_items
        .work_items
        .iter_mut()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .expect("target Work")
        .execution_containers
        .push(WorkspaceExecutionContainerRef {
            branch: Some(T812_TARGET_BRANCH.to_string()),
            worktree_path: Some(foreign_worktree),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
    save_workspace_work_items_projection_to_path(&fixture.work_items_path, &work_items)
        .expect("seed the other host's execution container");

    t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Active),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("another host's container must not block this one".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("an execution container from another host must not fail the transaction");
}

#[test]
fn issue_4783_session_bound_done_survives_full_rebuild_and_transaction_recovery() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let mut fixture = t812_seed_session_bound_fixture(temp.path());
    let base_id = canonical_work_id(
        &fixture.target.project_state_root,
        Some(T812_TARGET_BRANCH),
        Some(&fixture.target.worktree_identity),
    )
    .unwrap();
    fixture.target.work_id = base_id.clone();
    let mut current = load_workspace_projection_from_path(&fixture.current_path)
        .unwrap()
        .unwrap();
    current.agents[0].workspace_id = Some(base_id.clone());
    save_workspace_projection_to_path_unlocked(&fixture.current_path, &current).unwrap();
    let mut works = load_workspace_work_items_from_path(&fixture.work_items_path)
        .unwrap()
        .unwrap();
    works.work_items[0].id = base_id.clone();
    works.work_items[0].events[0].work_item_id = base_id.clone();
    let start = works.work_items[0].events[0].clone();
    let start_content = serde_json::to_string(&start).unwrap();
    fs::write(&fixture.events_path, format!("{start_content}\n")).unwrap();
    save_workspace_work_items_projection_to_path(&fixture.work_items_path, &works).unwrap();

    let done_event = std::cell::RefCell::new(None);
    update_workspace_projection_with_journal_for_resolved_work_target(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.into()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
        TrackedWorkEventPolicy::Persist,
        |_, _| Ok(()),
        |event, _| {
            event.id = "issue-4783-authenticated-done".into();
            done_event.replace(Some(event.clone()));
            Ok(())
        },
    )
    .expect("authenticated Done commits");
    let done = done_event.into_inner().unwrap();
    let done_works = load_workspace_work_items_from_path(&fixture.work_items_path)
        .unwrap()
        .unwrap();
    let done_shard =
        gwt_repo_local_work_event_shard_path(&fixture.target.work_event_root, &done.id);
    let done_content = fs::read_to_string(&done_shard).unwrap();
    assert_eq!(
        done_content.as_bytes(),
        canonical_workspace_work_event_bytes(&done, &fixture.target.work_event_root).unwrap()
    );

    let successor_id = successor_work_id(&base_id);
    let mut successor = WorkEvent::new(
        WorkEventKind::Start,
        &successor_id,
        done.updated_at + time::Duration::seconds(1),
    );
    successor.owner = start.owner.clone();
    successor.agent_session_id = Some("issue-4783-current-successor".into());
    successor.agent_id = start.agent_id.clone();
    successor.execution_container = start.execution_container.clone();
    successor.related_work_item_id = Some(base_id.clone());
    transact_workspace_state_for_work_event_root(
        &fixture.target.project_state_root,
        &fixture.target.work_event_root,
        |projection, existing, _| {
            assert!(existing
                .work_items
                .iter()
                .find(|work| work.id == base_id)
                .unwrap()
                .is_terminal());
            let mut agent = projection.agents[0].clone();
            agent.session_id = successor.agent_session_id.clone().unwrap();
            agent.workspace_id = Some(successor_id.clone());
            agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
            projection.agents.push(agent);
            Ok(((), vec![successor.clone()]))
        },
    )
    .expect("valid successor and assignment commit");
    let current_before = fs::read(&fixture.current_path).unwrap();
    let successor_content = fs::read_to_string(gwt_repo_local_work_event_shard_path(
        &fixture.target.work_event_root,
        &successor.id,
    ))
    .unwrap();
    let close_path = fixture
        .work_items_path
        .with_file_name("work-events-closed.jsonl");
    let report = crate::work_events_intake::rebuild_work_events_paths(
        &fixture.work_items_path,
        [
            start_content.as_str(),
            done_content.as_str(),
            successor_content.as_str(),
        ],
        Some(&close_path),
    )
    .expect("full shared-source rebuild");
    assert_eq!(
        report.skipped_close_kind, 1,
        "shared Done remains non-authoritative"
    );
    let rebuilt = load_workspace_work_items_from_path(&fixture.work_items_path)
        .unwrap()
        .unwrap();
    assert!(
        rebuilt
            .work_items
            .iter()
            .find(|work| work.id == base_id)
            .unwrap()
            .is_terminal(),
        "authenticated Done must remain terminal after a complete rebuild"
    );
    assert_eq!(
        current_work_id(
            &rebuilt,
            &fixture.target.project_state_root,
            Some(T812_TARGET_BRANCH),
            Some(&fixture.target.worktree_identity)
        ),
        Some(successor_id)
    );
    assert_eq!(
        fs::read(&fixture.current_path).unwrap(),
        current_before,
        "current successor assignment is untouched"
    );
    let close_before = fs::read(&close_path).unwrap();
    assert_eq!(
        serde_json::from_slice::<WorkEvent>(&close_before).unwrap(),
        done,
        "local close retains the audit identity"
    );

    // Replay a durable marker whose snapshots are older than the successor.
    // Recovery must repair the interrupted close append without rewinding either
    // the current assignment or the newer Work projection.
    let works_before = fs::read(&fixture.work_items_path).unwrap();
    fs::write(&close_path, b"{interrupted-close").unwrap();
    let (mut transaction, _) = marker_path_contract_transaction(
        temp.path(),
        4,
        gwt_repo_local_work_events_dir(&fixture.target.work_event_root),
    );
    transaction.current_path = fixture.current_path.clone();
    transaction.work_items_path = fixture.work_items_path.clone();
    transaction.events = vec![done];
    transaction.work_items = Some(done_works);
    write_pending_transaction_markers(&transaction);
    with_workspace_current_and_work_items_lock(
        &fixture.current_path,
        &fixture.work_items_path,
        || Ok(()),
    )
    .unwrap();
    assert_eq!(fs::read(&close_path).unwrap(), close_before);
    assert_eq!(fs::read(&fixture.current_path).unwrap(), current_before);
    assert_eq!(fs::read(&fixture.work_items_path).unwrap(), works_before);
    assert_eq!(fs::read_to_string(done_shard).unwrap(), done_content);
}

#[cfg(unix)]
#[test]
fn issue_4783_done_rejects_a_symlinked_local_close_before_reserving_an_obligation() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let close_path = fixture
        .work_items_path
        .with_file_name("work-events-closed.jsonl");
    let external = temp.path().join("external-close");
    fs::write(&external, b"untouched").unwrap();
    std::os::unix::fs::symlink(&external, &close_path).unwrap();
    let before = fixture.state_bytes();
    let reserved = std::cell::Cell::new(false);
    let result = update_workspace_projection_with_journal_for_resolved_work_target(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.into()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
        TrackedWorkEventPolicy::Persist,
        |_, _| Ok(()),
        |_, _| {
            reserved.set(true);
            Ok(())
        },
    );
    assert!(result.is_err(), "an indirect close stream must be refused");
    assert!(
        !reserved.get(),
        "path refusal precedes the external obligation"
    );
    assert_eq!(fixture.state_bytes(), before);
    assert_eq!(fs::read(&external).unwrap(), b"untouched");
    assert!(!pending_workspace_state_transaction_path(&fixture.current_path).exists());
    assert!(
        !pending_workspace_state_transaction_path_for_work_items(&fixture.work_items_path).exists()
    );
}

#[test]
fn session_bound_update_runs_pre_persist_hook_before_any_surface_mutation() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let before = fixture.state_bytes();

    let result = update_workspace_projection_with_journal_for_resolved_work_target(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("must remain in memory only".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
        TrackedWorkEventPolicy::Persist,
        |_, _| Ok(()),
        |event, entry| {
            assert_eq!(event.kind, WorkEventKind::Done);
            assert_eq!(event.work_item_id, T812_TARGET_WORK_ID);
            assert_eq!(event.agent_session_id.as_deref(), Some(T812_SESSION_ID));
            assert_eq!(entry.status_category, Some(WorkspaceStatusCategory::Done));
            Err(GwtError::Other(
                "synthetic write-ahead reservation failure".to_string(),
            ))
        },
    );
    let after = fixture.state_bytes();

    t812_assert_rejected_without_mutation(
        &result,
        &before,
        &after,
        "pre-persist reservation failure",
    );
}

/// PR #8221: the Host revalidation may judge the Session assignment from the
/// snapshot this transaction read under the Work locks. A writer that bypasses
/// those locks and changes current.json after the snapshot must still stop the
/// commit, before an obligation is reserved or any surface is published.
#[test]
fn session_bound_update_rejects_a_current_assignment_changed_after_the_locked_snapshot() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let current_before = fs::read(&fixture.current_path).unwrap();
    let works_before = fs::read(&fixture.work_items_path).unwrap();
    let reserved = std::cell::Cell::new(false);
    let mut bypassed = Vec::new();

    let result = update_workspace_projection_with_journal_for_resolved_work_target(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("must not publish against a changed assignment".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
        TrackedWorkEventPolicy::Persist,
        |projection, _| {
            let mut unassigned = projection.clone();
            unassigned
                .agents
                .retain(|agent| agent.session_id != T812_SESSION_ID);
            bypassed = serde_json::to_vec_pretty(&unassigned).unwrap();
            fs::write(&fixture.current_path, &bypassed).unwrap();
            Ok(())
        },
        |_, _| {
            reserved.set(true);
            Ok(())
        },
    );

    assert_ne!(bypassed, current_before, "the fixture assigns the Session");
    assert!(
        result.is_err(),
        "a current assignment changed after the snapshot must be refused"
    );
    assert!(
        !reserved.get(),
        "the refusal precedes the pre-persist reservation"
    );
    assert_eq!(fs::read(&fixture.current_path).unwrap(), bypassed);
    assert_eq!(fs::read(&fixture.work_items_path).unwrap(), works_before);
    assert!(!pending_workspace_state_transaction_path(&fixture.current_path).exists());
    assert!(
        !pending_workspace_state_transaction_path_for_work_items(&fixture.work_items_path).exists()
    );
}

#[test]
fn session_bound_update_persists_identity_rewritten_by_pre_persist_recovery() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let recovered_event_id = "event-recovered-before-persist";
    let recovered_journal_id = "journal-recovered-before-persist";

    let entry = update_workspace_projection_with_journal_for_resolved_work_target_with_provenance(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("durable retry identity".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
        TrackedWorkEventPolicy::Persist,
        Some(WorkTerminalProvenance {
            source_operation: "workspace.update".to_string(),
            authority_class: WorkAuthorityClass::PrimaryAgent,
            execution_generation: Some("generation-1".to_string()),
        }),
        |_, _| Ok(()),
        |event, entry| {
            event.id = recovered_event_id.to_string();
            entry.id = recovered_journal_id.to_string();
            Ok(())
        },
    )
    .expect("identity recovery should flow through the ordinary transaction");

    assert_eq!(entry.id, recovered_journal_id);
    assert_eq!(
        fs::read_to_string(gwt_repo_local_work_event_shard_path(
            &fixture.target.work_event_root,
            recovered_event_id,
        ))
        .expect("read recovered event shard")
        .lines()
        .next()
        .map(|line| serde_json::from_str::<WorkEvent>(line).expect("parse recovered event"))
        .expect("recovered event")
        .id,
        recovered_event_id,
    );
    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems exist");
    let target = work_items
        .work_items
        .iter()
        .find(|item| item.id == T812_TARGET_WORK_ID)
        .expect("target Work");
    assert_eq!(
        target.events.last().expect("projected recovered event").id,
        recovered_event_id
    );
    let terminal = target
        .current_terminal_event()
        .expect("attributable terminal event");
    assert_eq!(
        terminal.source_operation.as_deref(),
        Some("workspace.update")
    );
    assert_eq!(
        terminal.authority_class,
        Some(WorkAuthorityClass::PrimaryAgent)
    );
    assert_eq!(
        terminal.execution_generation.as_deref(),
        Some("generation-1")
    );
}

#[test]
fn session_bound_update_rejects_non_identity_pre_persist_rewrites_without_mutation() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let before = fixture.state_bytes();

    let result = update_workspace_projection_with_journal_for_resolved_work_target(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("must reject semantic rewrite".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
        TrackedWorkEventPolicy::Persist,
        |_, _| Ok(()),
        |event, entry| {
            event.work_item_id = "work-illegal-rewrite".to_string();
            entry.summary = Some("illegal journal rewrite".to_string());
            Ok(())
        },
    );

    let after = fixture.state_bytes();
    t812_assert_rejected_without_mutation(
        &result,
        &before,
        &after,
        "non-identity pre-persist rewrite",
    );
}

#[test]
fn session_bound_update_accepts_same_session_subordinate_helper() {
    const RAW_PROVIDER_ACTOR_ID: &str = "provider-thread-private-sentinel-86";

    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let mut current = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load shared current")
        .expect("shared current");
    let mut helper = current.agents[0].clone();
    helper.window_id = Some(RAW_PROVIDER_ACTOR_ID.to_string());
    helper.display_name = "Codex subordinate helper".to_string();
    helper.updated_at += time::Duration::seconds(1);
    current.agents.push(helper);
    save_workspace_projection_to_path(&fixture.current_path, &current)
        .expect("seed same-Session helper");

    t812_apply_resolved_workspace_update(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("Same-Session helper status".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("same-Session subordinate helper must be authorized");

    let events = t812_read_events(&fixture.events_path);
    let event = events.last().expect("helper Work event");
    assert_eq!(event.work_item_id, T812_TARGET_WORK_ID);
    assert_eq!(event.agent_session_id.as_deref(), Some(T812_SESSION_ID));
    assert!(
        !serde_json::to_string(event)
            .expect("serialize helper event")
            .contains(RAW_PROVIDER_ACTOR_ID),
        "provider actor id is inspection-only and must not enter tracked Work events"
    );
}

#[test]
fn session_bound_update_revalidates_assignment_after_lock_wait_without_mutation() {
    use fs2::FileExt;

    const REASSIGNED_WORK_ID: &str = "work-reassigned-while-waiting";
    const REASSIGNED_BRANCH: &str = "work/reassigned-while-waiting";

    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let reassigned_worktree = temp.path().join("reassigned-worktree");
    fs::create_dir_all(&reassigned_worktree).expect("reassigned worktree");

    let reassigned_at = "2026-07-22T01:05:00Z".parse::<UtcTimestamp>().unwrap();
    let reassigned_container = WorkspaceExecutionContainerRef {
        branch: Some(REASSIGNED_BRANCH.to_string()),
        worktree_path: Some(reassigned_worktree.clone()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };
    let mut reassigned_start = WorkEvent::new(
        WorkEventKind::Start,
        REASSIGNED_WORK_ID,
        reassigned_at - time::Duration::seconds(1),
    );
    reassigned_start.title = Some("Reassigned Work".to_string());
    reassigned_start.owner = Some("SPEC-reassigned-owner".to_string());
    reassigned_start.status_category = Some(WorkspaceStatusCategory::Active);
    reassigned_start.execution_container = Some(reassigned_container);
    let mut work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load Work projection")
        .expect("Work projection");
    assert_eq!(
        work_items.apply_event(reassigned_start.clone()),
        WorkEventApplyOutcome::Applied
    );
    save_workspace_work_items_projection_to_path(&fixture.work_items_path, &work_items)
        .expect("seed reassignment target");
    append_workspace_work_event_to_path(&fixture.events_path, &reassigned_start)
        .expect("seed reassignment event");

    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(fixture.work_items_path.with_extension("lock"))
        .expect("open Work transaction lock");
    lock.lock_exclusive().expect("hold Work transaction lock");

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let thread_home = home.path().to_path_buf();
    let target = fixture.target.clone();
    let handle = std::thread::spawn(move || {
        let _home = ScopedHome::set(&thread_home);
        started_tx.send(()).expect("signal mutation start");
        t812_apply_resolved_workspace_update(
            &target,
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: Some("must not land on reassigned Work".to_string()),
                progress_summary: None,
                agent_session_id: Some(T812_SESSION_ID.to_string()),
                agent_current_focus: None,
                agent_title_summary: None,
            },
        )
    });
    started_rx.recv().expect("mutation thread started");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "mutation must be waiting on the Work transaction lock"
    );

    let mut reassigned_current = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current for reassignment")
        .expect("current for reassignment");
    let agent = reassigned_current
        .latest_agent_for_session_mut(T812_SESSION_ID)
        .expect("assigned Session");
    agent.workspace_id = Some(REASSIGNED_WORK_ID.to_string());
    agent.branch = Some(REASSIGNED_BRANCH.to_string());
    agent.worktree_path = Some(reassigned_worktree);
    agent.updated_at = reassigned_at;
    reassigned_current.updated_at = reassigned_at;
    save_workspace_projection_to_path_unlocked(&fixture.current_path, &reassigned_current)
        .expect("commit concurrent reassignment");
    let after_reassignment = fixture.state_bytes();

    FileExt::unlock(&lock).expect("release Work transaction lock");
    let result = handle.join().expect("join mutation thread");
    let after_attempt = fixture.state_bytes();

    t812_assert_rejected_without_mutation(
        &result,
        &after_reassignment,
        &after_attempt,
        "stale resolved target after lock-time reassignment",
    );
}

/// Issue #3278: `TrackedWorkEventPolicy::SkipTracked` must leave the git-tracked
/// `events.jsonl` byte-for-byte unchanged (so a settled/merged worktree stays
/// clean) while the machine-local projection still records the coordination
/// update.
#[test]
fn skip_tracked_policy_leaves_committed_events_log_untouched() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let project_state_root = temp.path().join("workspace-home");
    let worktree = temp.path().join("workspace-home/work/20260722-0100");
    init_test_git_repo(&worktree);

    let mut projection = WorkspaceProjection::default_for_project(&project_state_root);
    projection.id = canonical_work_id(&project_state_root, Some("develop"), None).unwrap();
    projection.agents.push(WorkspaceAgentSummary {
        session_id: "session-current".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(worktree.clone()),
        branch: Some("work/20260722-0100".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: UtcTimestamp::now(),
    });
    save_workspace_projection(&project_state_root, &projection).expect("seed projection");

    let update = |focus: &str| WorkspaceProjectionUpdate {
        title: None,
        status_category: None,
        status_text: None,
        owner: None,
        next_action: None,
        summary: None,
        progress_summary: None,
        agent_session_id: Some("session-current".to_string()),
        agent_current_focus: Some(focus.to_string()),
        agent_title_summary: None,
    };

    // Active work: the event is appended to the tracked log (bundled into commits).
    update_workspace_projection_with_journal_for_work_event_root(
        &project_state_root,
        &worktree,
        update("active focus"),
        TrackedWorkEventPolicy::Persist,
    )
    .expect("persist update");

    let events_dir = gwt_repo_local_work_events_dir(&worktree);
    let after_persist = read_work_event_shards(&events_dir);
    assert_eq!(
        after_persist.len(),
        1,
        "active update creates one tracked event shard"
    );

    // Settled work: a coordination-only update must not touch the tracked log.
    update_workspace_projection_with_journal_for_work_event_root(
        &project_state_root,
        &worktree,
        update("post-completion focus"),
        TrackedWorkEventPolicy::SkipTracked,
    )
    .expect("skip-tracked update");

    assert_eq!(
        read_work_event_shards(&events_dir),
        after_persist,
        "SkipTracked must leave every committed event shard byte-for-byte unchanged"
    );

    let saved = load_workspace_projection(&project_state_root)
        .expect("load projection")
        .expect("projection exists");
    let agent = saved
        .agents
        .iter()
        .find(|agent| agent.session_id == "session-current")
        .expect("agent row");
    assert_eq!(
        agent.current_focus.as_deref(),
        Some("post-completion focus"),
        "machine-local projection must still reflect the coordination update"
    );
}

#[test]
fn workspace_work_items_synthesize_from_legacy_current_and_journal_without_rewrite() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let current_path = temp.path().join("project-state/current.json");
    let journal_path = temp.path().join("project-state/journal.jsonl");
    let work_items_path = temp.path().join("project-state/works.json");
    let first_at = "2026-05-11T02:00:00Z".parse::<UtcTimestamp>().unwrap();
    let second_at = "2026-05-11T02:05:00Z".parse::<UtcTimestamp>().unwrap();

    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = "workspace-current".to_string();
    projection.title = "Workspace WorkItem history".to_string();
    projection.status_category = WorkspaceStatusCategory::Active;
    projection.status_text = "Implementing WorkItem projection".to_string();
    projection.summary = Some("Legacy current state remains readable.".to_string());
    projection.owner = Some("SPEC-2359".to_string());
    projection.board_refs.push("board-legacy-1".to_string());
    let mut foreign_agent = assigned_agent("session-foreign", "codex", "workspace-other");
    foreign_agent.status_category = WorkspaceStatusCategory::Blocked;
    foreign_agent.updated_at = second_at;
    let mut stale_agent = foreign_agent.clone();
    stale_agent.workspace_id = Some(projection.id.clone());
    stale_agent.updated_at = first_at;
    projection.agents.push(stale_agent);
    projection.agents.push(foreign_agent);
    save_workspace_projection_to_path(&current_path, &projection).expect("save legacy projection");

    append_workspace_journal_entry_to_path(
        &journal_path,
        &WorkspaceJournalEntry {
            id: "journal-start".to_string(),
            project_root: project_root.clone(),
            title: Some("Workspace WorkItem history".to_string()),
            status_category: Some(WorkspaceStatusCategory::Active),
            status_text: Some("Started".to_string()),
            owner: Some("SPEC-2359".to_string()),
            next_action: None,
            summary: Some("Started from legacy journal.".to_string()),
            progress_summary: None,
            agent_session_id: Some("session-legacy".to_string()),
            agent_current_focus: Some("Implement lifecycle events".to_string()),
            agent_title_summary: Some("WorkItem history".to_string()),
            updated_at: first_at,
        },
    )
    .expect("append first journal");
    append_workspace_journal_entry_to_path(
        &journal_path,
        &WorkspaceJournalEntry {
            id: "journal-update".to_string(),
            project_root: project_root.clone(),
            title: None,
            status_category: Some(WorkspaceStatusCategory::Blocked),
            status_text: Some("Waiting for coordination decision".to_string()),
            owner: Some("SPEC-2359".to_string()),
            next_action: Some("Post Board handoff".to_string()),
            summary: Some("Blocked state from legacy journal.".to_string()),
            progress_summary: None,
            agent_session_id: Some("session-legacy".to_string()),
            agent_current_focus: None,
            agent_title_summary: Some("WorkItem history".to_string()),
            updated_at: second_at,
        },
    )
    .expect("append second journal");

    let synthesized = load_or_synthesize_workspace_work_items_from_paths(
        &work_items_path,
        &current_path,
        &journal_path,
        &project_root,
    )
    .expect("synthesize work items");

    assert_eq!(synthesized.work_items.len(), 1);
    let item = &synthesized.work_items[0];
    assert_eq!(item.id, "workspace-current");
    assert_eq!(item.title, "Work WorkItem history");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Active);
    assert_eq!(item.owner.as_deref(), Some("SPEC-2359"));
    assert_eq!(item.agents.len(), 1);
    assert_eq!(item.agents[0].session_id, "session-legacy");
    assert_eq!(item.board_refs, vec!["board-legacy-1".to_string()]);
    assert_eq!(item.events.len(), 2);
    assert_eq!(
        item.events[0].summary.as_deref(),
        Some("Started from legacy journal.")
    );
    assert_eq!(item.events[1].kind, WorkEventKind::Blocked);
    assert!(
        !work_items_path.exists(),
        "legacy migration must be read-only until a real WorkItem event is recorded"
    );
}

#[test]
fn workspace_update_persists_agent_title_summary_separately_from_focus() {
    let updated_at = "2026-05-07T02:30:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project("/repo");
    projection.agents.push(WorkspaceAgentSummary {
        session_id: "session-1".to_string(),
        window_id: Some("tab-1::agent-1".to_string()),
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: None,
        branch: None,
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: None,
        updated_at,
    });

    let journal = projection.apply_update(
        WorkspaceProjectionUpdate {
            title: None,
            status_category: None,
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-1".to_string()),
            agent_current_focus: Some(
                "Implementing title-summary support across Board and Workspace".to_string(),
            ),
            agent_title_summary: Some("Title summary support".to_string()),
        },
        updated_at,
    );

    assert_eq!(
        projection.agents[0].current_focus.as_deref(),
        Some("Implementing title-summary support across Board and Workspace")
    );
    assert_eq!(
        projection.agents[0].title_summary.as_deref(),
        Some("Title summary support")
    );
    assert_eq!(
        journal.agent_current_focus.as_deref(),
        Some("Implementing title-summary support across Board and Workspace")
    );
    assert_eq!(
        journal.agent_title_summary.as_deref(),
        Some("Title summary support")
    );
}

#[test]
fn recent_workspace_journal_entries_load_newest_first_with_limit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let current_path = temp.path().join("project-state/current.json");
    let journal_path = temp.path().join("project-state/journal.jsonl");
    let first_at = "2026-05-07T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let second_at = "2026-05-07T01:05:00Z".parse::<UtcTimestamp>().unwrap();

    update_workspace_projection_with_journal_paths_at(
        &current_path,
        &journal_path,
        &project_root,
        WorkspaceProjectionUpdate {
            title: Some("Workspace Overview".to_string()),
            status_category: Some(WorkspaceStatusCategory::Active),
            status_text: Some("Drafting overview".to_string()),
            owner: Some("SPEC-2359".to_string()),
            next_action: None,
            summary: Some("First summary".to_string()),
            progress_summary: None,
            agent_session_id: None,
            agent_current_focus: None,
            agent_title_summary: None,
        },
        first_at,
    )
    .expect("first update");
    update_workspace_projection_with_journal_paths_at(
        &current_path,
        &journal_path,
        &project_root,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Idle),
            status_text: Some("Ready for review".to_string()),
            owner: Some("SPEC-2359".to_string()),
            next_action: Some("Review Workspace Overview".to_string()),
            summary: Some("Second summary".to_string()),
            progress_summary: None,
            agent_session_id: None,
            agent_current_focus: None,
            agent_title_summary: None,
        },
        second_at,
    )
    .expect("second update");

    let recent = load_recent_workspace_journal_entries_from_path(&journal_path, 1)
        .expect("recent journal entries");

    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].summary.as_deref(), Some("Second summary"));
    assert_eq!(recent[0].updated_at, second_at);
}

fn assigned_agent(session_id: &str, agent_id: &str, workspace_id: &str) -> WorkspaceAgentSummary {
    WorkspaceAgentSummary {
        session_id: session_id.into(),
        window_id: None,
        agent_id: agent_id.into(),
        display_name: agent_id.into(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: None,
        branch: None,
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: Some(workspace_id.into()),
        updated_at: UtcTimestamp::now(),
    }
}

fn unassigned_agent(session_id: &str, agent_id: &str) -> WorkspaceAgentSummary {
    let mut a = assigned_agent(session_id, agent_id, "_unused");
    a.affiliation_status = WorkspaceAgentAffiliationStatus::Unassigned;
    a.workspace_id = None;
    a
}

fn lock_test_env() -> crate::test_support::EnvLockGuard {
    crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn resolve_workspace_id_for_session_returns_assigned_workspace_id() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    projection
        .agents
        .push(assigned_agent("sess-A", "codex", "ws-1"));
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        resolve_workspace_id_for_session(dir.path(), "sess-A"),
        Some("ws-1".into())
    );
}

#[test]
fn resolve_workspace_id_for_session_returns_none_for_unassigned_agent() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    projection.agents.push(unassigned_agent("sess-B", "codex"));
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(resolve_workspace_id_for_session(dir.path(), "sess-B"), None);
}

#[test]
fn resolve_workspace_id_for_session_uses_latest_duplicate_agent_row() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let older = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let newer = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    let mut old_assignment = assigned_agent("sess-duplicate", "codex", "work-old");
    old_assignment.updated_at = older;
    let mut new_assignment = assigned_agent("sess-duplicate", "codex", "work-new");
    new_assignment.updated_at = newer;
    projection.agents.extend([old_assignment, new_assignment]);
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        try_resolve_workspace_id_for_session(dir.path(), "sess-duplicate").unwrap(),
        Some("work-new".to_string())
    );

    projection.agents[0].updated_at = newer;
    save_workspace_projection(dir.path(), &projection).unwrap();
    let stable_assignment =
        try_resolve_workspace_id_for_session(dir.path(), "sess-duplicate").unwrap();
    projection.agents.reverse();
    save_workspace_projection(dir.path(), &projection).unwrap();
    assert_eq!(
        try_resolve_workspace_id_for_session(dir.path(), "sess-duplicate").unwrap(),
        stable_assignment,
        "equal timestamps use a stable row-content tie-break independent of projection order"
    );
}

#[test]
fn resolve_workspace_id_for_session_does_not_fall_back_past_latest_unassigned_row() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let older = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let newer = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    let mut old_assignment = assigned_agent("sess-duplicate", "codex", "work-old");
    old_assignment.updated_at = older;
    let mut current_unassigned = unassigned_agent("sess-duplicate", "codex");
    current_unassigned.updated_at = newer;
    projection
        .agents
        .extend([old_assignment, current_unassigned]);
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        try_resolve_workspace_id_for_session(dir.path(), "sess-duplicate").unwrap(),
        None
    );
}

#[test]
fn resolve_workspace_id_for_session_returns_none_when_session_missing() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let projection = WorkspaceProjection::default_for_project(dir.path());
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        resolve_workspace_id_for_session(dir.path(), "sess-missing"),
        None
    );
}

#[test]
fn session_workspace_resolvers_preserve_strict_and_best_effort_error_semantics() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let path = gwt_workspace_projection_path_for_repo_path(dir.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "{").unwrap();

    assert!(try_resolve_workspace_id_for_session(dir.path(), "sess-corrupt").is_err());
    assert_eq!(
        resolve_workspace_id_for_session(dir.path(), "sess-corrupt"),
        None
    );
}

#[test]
fn resolve_workspace_id_for_mention_session_matches_session_id() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    projection
        .agents
        .push(assigned_agent("sess-C", "codex", "ws-2"));
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "session", "sess-C"),
        Some("ws-2".into())
    );
}

#[test]
fn resolve_workspace_id_for_mention_agent_matches_display_or_agent_id() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    projection
        .agents
        .push(assigned_agent("sess-D", "codex", "ws-3"));
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "agent", "codex"),
        Some("ws-3".into())
    );
    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "agent", "Codex"),
        Some("ws-3".into()),
        "case-insensitive display-name match"
    );
}

#[test]
fn resolve_workspace_id_for_mention_uses_latest_duplicate_session_row() {
    let dir = tempfile::tempdir().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    let old_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let new_at = old_at + time::Duration::hours(1);
    let mut stale = assigned_agent("sess-mention-duplicate", "codex", "work-stale");
    stale.updated_at = old_at;
    let mut current = assigned_agent("sess-mention-duplicate", "codex", "work-current");
    current.updated_at = new_at;
    projection.agents = vec![stale, current];
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "session", "sess-mention-duplicate"),
        Some("work-current".to_string())
    );
    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "agent", "codex"),
        Some("work-current".to_string())
    );

    projection.agents[1].affiliation_status = WorkspaceAgentAffiliationStatus::Unassigned;
    projection.agents[1].workspace_id = None;
    projection.agents[1].updated_at = new_at + time::Duration::hours(1);
    save_workspace_projection(dir.path(), &projection).unwrap();
    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "session", "sess-mention-duplicate"),
        None
    );
    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "agent", "codex"),
        None
    );
}

#[test]
fn resolve_workspace_id_for_mention_returns_none_for_unassigned_target() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    projection.agents.push(unassigned_agent("sess-E", "codex"));
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "session", "sess-E"),
        None
    );
    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "agent", "codex"),
        None
    );
}

#[test]
fn resolve_workspace_id_for_mention_user_or_branch_kind_returns_none() {
    let _guard = lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let mut projection = WorkspaceProjection::default_for_project(dir.path());
    projection
        .agents
        .push(assigned_agent("sess-F", "codex", "ws-4"));
    save_workspace_projection(dir.path(), &projection).unwrap();

    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "user", "akiojin"),
        None
    );
    assert_eq!(
        resolve_workspace_id_for_mention(dir.path(), "branch", "feature/x"),
        None
    );
}

#[test]
fn classify_workspace_projections_deletes_empty_default_projection() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let repo = tempfile::tempdir().expect("repo");
    let projection = WorkspaceProjection::default_for_project(repo.path());
    save_workspace_projection(repo.path(), &projection).expect("save projection");

    let plan = classify_workspace_projections(
        &home.path().join(".gwt/projects"),
        &WorkspaceRetentionConfig::default(),
        UtcTimestamp::now(),
        |_| false,
    )
    .expect("classify projections");

    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].workspace_id, projection.id);
    assert_eq!(plan[0].stale_reason, Some(StaleReason::EmptyProjection));
    assert_eq!(plan[0].action, PruneAction::Delete);
}

#[test]
fn classify_workspace_projections_deletes_empty_projection_with_agent_stub() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let repo = tempfile::tempdir().expect("repo");
    let mut projection = WorkspaceProjection::default_for_project(repo.path());
    projection
        .agents
        .push(unassigned_agent("sess-stub", "codex"));
    save_workspace_projection(repo.path(), &projection).expect("save projection");

    let plan = classify_workspace_projections(
        &home.path().join(".gwt/projects"),
        &WorkspaceRetentionConfig::default(),
        UtcTimestamp::now(),
        |_| false,
    )
    .expect("classify projections");

    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].stale_reason, Some(StaleReason::EmptyProjection));
    assert_eq!(plan[0].action, PruneAction::Delete);
}

#[test]
fn classify_workspace_projections_keeps_projection_with_agent_worktree() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let repo = tempfile::tempdir().expect("repo");
    let worktree = tempfile::tempdir().expect("worktree");
    let mut projection = WorkspaceProjection::default_for_project(repo.path());
    let mut agent = unassigned_agent("sess-real", "codex");
    agent.worktree_path = Some(worktree.path().to_path_buf());
    projection.agents.push(agent);
    save_workspace_projection(repo.path(), &projection).expect("save projection");

    let plan = classify_workspace_projections(
        &home.path().join(".gwt/projects"),
        &WorkspaceRetentionConfig::default(),
        UtcTimestamp::now(),
        |_| false,
    )
    .expect("classify projections");

    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].stale_reason, None);
    assert!(matches!(
        plan[0].action,
        PruneAction::Skip {
            reason: PruneSkipReason::NotStale
        }
    ));
}

#[test]
fn apply_prune_plan_removes_empty_project_dir_after_projection_delete() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let repo = tempfile::tempdir().expect("repo");
    let projection = WorkspaceProjection::default_for_project(repo.path());
    save_workspace_projection(repo.path(), &projection).expect("save projection");

    let project_dir = gwt_project_dir_for_repo_path(repo.path());
    let plan = classify_workspace_projections(
        &home.path().join(".gwt/projects"),
        &WorkspaceRetentionConfig::default(),
        UtcTimestamp::now(),
        |_| false,
    )
    .expect("classify projections");

    let summary = apply_prune_plan(&plan, false).expect("apply prune");

    assert_eq!(summary.deleted, 1);
    assert!(
        !project_dir.exists(),
        "empty project dir should be removed after deleting its only projection"
    );
}

// SPEC-2359 US-37 / T-236..T-239: auto-done emit helper and retroactive migration scanner.

#[test]
fn auto_done_emit_helper_appends_single_done_event_and_marks_work_item_done() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let started_at = "2026-05-13T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let done_at = "2026-05-13T02:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut start = WorkEvent::new(WorkEventKind::Start, "wi-auto-done", started_at);
    start.title = Some("Auto-done test work".to_string());
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, start)
        .expect("record start event");

    let emitted = emit_workspace_done_event_if_absent_paths(
        &work_items_path,
        &events_path,
        "wi-auto-done",
        done_at,
    )
    .expect("emit done");
    assert!(emitted, "first call must append a Done event");

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load work items")
        .expect("work items");
    assert_eq!(projection.work_items.len(), 1);
    let item = &projection.work_items[0];
    assert_eq!(item.id, "wi-auto-done");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.completed_at, Some(done_at));

    let events_text = std::fs::read_to_string(&events_path).expect("read events");
    let done_lines = events_text
        .lines()
        .filter(|line| line.contains("\"kind\":\"done\"") && line.contains("wi-auto-done"))
        .count();
    assert_eq!(done_lines, 1, "exactly one Done event must be persisted");
}

#[test]
fn auto_done_emit_helper_is_idempotent_per_work_item_id() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let started_at = "2026-05-13T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let first_done_at = "2026-05-13T02:00:00Z".parse::<UtcTimestamp>().unwrap();
    let second_done_at = "2026-05-13T03:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut start = WorkEvent::new(WorkEventKind::Start, "wi-idempotent", started_at);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, start)
        .expect("record start event");

    let first = emit_workspace_done_event_if_absent_paths(
        &work_items_path,
        &events_path,
        "wi-idempotent",
        first_done_at,
    )
    .expect("first emit");
    let second = emit_workspace_done_event_if_absent_paths(
        &work_items_path,
        &events_path,
        "wi-idempotent",
        second_done_at,
    )
    .expect("second emit");

    assert!(first, "first call must append Done");
    assert!(!second, "second call must be a noop");

    let events_text = std::fs::read_to_string(&events_path).expect("read events");
    let done_lines = events_text
        .lines()
        .filter(|line| line.contains("\"kind\":\"done\"") && line.contains("wi-idempotent"))
        .count();
    assert_eq!(done_lines, 1, "Done event must not be duplicated");

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load work items")
        .expect("work items");
    let item = &projection.work_items[0];
    assert_eq!(item.completed_at, Some(first_done_at));
}

#[test]
fn terminal_emit_does_not_create_a_missing_work_item() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("project-state/work-events-closed.jsonl");
    save_workspace_work_items_projection_to_path(
        &work_items_path,
        &WorkItemsProjection::empty(UtcTimestamp::now()),
    )
    .unwrap();

    assert!(!emit_workspace_done_event_if_absent_paths(
        &work_items_path,
        &events_path,
        "work-missing",
        UtcTimestamp::now(),
    )
    .unwrap());
    let projection = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    assert!(projection.work_items.is_empty());
    assert!(!events_path.exists());
}

#[test]
fn terminal_retry_recovers_durable_event_without_appending_a_second_close() {
    for (kind, label) in [
        (WorkEventKind::Done, "done"),
        (WorkEventKind::Discard, "discard"),
    ] {
        let temp = tempfile::tempdir().expect("tempdir");
        let work_items_path = temp.path().join("project-state/works.json");
        let shared_events_path = temp.path().join("shared/events.jsonl");
        let close_events_path = temp.path().join("local/work-events-closed.jsonl");
        let started_at = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let closed_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let work_id = format!("work-durable-{label}");
        let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, started_at);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();

        let mut durable = WorkEvent::new(kind, &work_id, closed_at);
        durable.id = format!("evt-durable-{label}");
        if kind == WorkEventKind::Done {
            durable.status_category = Some(WorkspaceStatusCategory::Done);
        }
        append_workspace_work_event_to_path(&close_events_path, &durable).unwrap();

        let emitted = match kind {
            WorkEventKind::Done => emit_workspace_done_event_if_absent_paths(
                &work_items_path,
                &close_events_path,
                &work_id,
                closed_at + time::Duration::minutes(1),
            ),
            WorkEventKind::Discard => emit_workspace_discard_event_if_absent_paths(
                &work_items_path,
                &close_events_path,
                &work_id,
                closed_at + time::Duration::minutes(1),
            ),
            _ => unreachable!(),
        }
        .unwrap();

        assert!(!emitted, "retry must reuse the durable {label} event");
        let projection = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .unwrap();
        assert!(item.is_terminal());
        assert_eq!(item.discarded, kind == WorkEventKind::Discard);
        let close_lines = std::fs::read_to_string(&close_events_path)
            .unwrap()
            .lines()
            .count();
        assert_eq!(close_lines, 1, "retry must not append a second {label}");
    }
}

#[test]
fn terminal_retry_refolds_durable_close_before_a_later_saved_heartbeat() {
    for (kind, label) in [
        (WorkEventKind::Done, "done"),
        (WorkEventKind::Discard, "discard"),
    ] {
        let temp = tempfile::tempdir().expect("tempdir");
        let work_items_path = temp.path().join("project-state/works.json");
        let shared_events_path = temp.path().join("shared/events.jsonl");
        let close_events_path = temp.path().join("local/work-events-closed.jsonl");
        let started_at = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let closed_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let heartbeat_at = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let retry_at = "2026-07-15T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let work_id = format!("work-heartbeat-recovery-{label}");
        let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, started_at);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();

        let mut durable = WorkEvent::new(kind, &work_id, closed_at);
        durable.id = format!("evt-heartbeat-durable-{label}");
        if kind == WorkEventKind::Done {
            durable.status_category = Some(WorkspaceStatusCategory::Done);
        }
        append_workspace_work_event_to_path(&close_events_path, &durable).unwrap();

        let mut projection = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let mut heartbeat = WorkEvent::new(WorkEventKind::Update, &work_id, heartbeat_at);
        heartbeat.id = format!("evt-later-heartbeat-{label}");
        heartbeat.status_category = Some(WorkspaceStatusCategory::Active);
        projection.apply_event(heartbeat);
        save_workspace_work_items_projection_to_path(&work_items_path, &projection).unwrap();

        let emitted = match kind {
            WorkEventKind::Done => emit_workspace_done_event_if_absent_paths(
                &work_items_path,
                &close_events_path,
                &work_id,
                retry_at,
            ),
            WorkEventKind::Discard => emit_workspace_discard_event_if_absent_paths(
                &work_items_path,
                &close_events_path,
                &work_id,
                retry_at,
            ),
            _ => unreachable!(),
        }
        .unwrap();

        assert!(
            !emitted,
            "retry must recover the earlier durable {label} before the later heartbeat"
        );
        let projection = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .unwrap();
        assert!(item.is_terminal());
        assert_eq!(item.discarded, kind == WorkEventKind::Discard);
        assert_eq!(
            std::fs::read_to_string(&close_events_path)
                .unwrap()
                .lines()
                .count(),
            1,
            "retry must not append a replacement {label}"
        );
    }
}

#[test]
fn terminal_retry_rejects_unknown_or_additive_machine_local_event_schema() {
    let cases = [
        (
            "unknown-kind",
            concat!(
                r#"{"id":"evt-local-correction","work_item_id":"work-local-strict","kind":"correction","updated_at":"2026-07-22T02:00:00Z"}"#,
                "\n"
            ),
        ),
        (
            "additive-field",
            concat!(
                r#"{"id":"evt-local-done","work_item_id":"work-local-strict","kind":"done","future_event_field":true,"updated_at":"2026-07-22T02:01:00Z"}"#,
                "\n"
            ),
        ),
    ];

    for (label, body) in cases {
        let temp = tempfile::tempdir().expect("tempdir");
        let work_items_path = temp.path().join("project-state/works.json");
        let shared_events_path = temp.path().join("shared/events.jsonl");
        let close_events_path = temp.path().join("local/work-events-closed.jsonl");
        let started_at = "2026-07-22T01:00:00Z".parse::<UtcTimestamp>().unwrap();
        let retry_at = "2026-07-22T03:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut start = WorkEvent::new(WorkEventKind::Start, "work-local-strict", started_at);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();
        fs::create_dir_all(close_events_path.parent().unwrap()).expect("create local state dir");
        fs::write(&close_events_path, body.as_bytes()).expect("write future lifecycle event");
        let original_projection = fs::read(&work_items_path).expect("snapshot projection");
        let original_close_log = fs::read(&close_events_path).expect("snapshot close log");

        assert!(
            emit_workspace_done_event_if_absent_paths(
                &work_items_path,
                &close_events_path,
                "work-local-strict",
                retry_at,
            )
            .is_err(),
            "machine-local {label} schema must fail closed during terminal recovery"
        );
        assert_eq!(
            fs::read(&work_items_path).expect("read preserved projection"),
            original_projection,
            "failed recovery must not mutate the saved projection"
        );
        assert_eq!(
            fs::read(&close_events_path).expect("read preserved close log"),
            original_close_log,
            "failed recovery must not append a conflicting terminal event"
        );
    }
}

#[test]
fn terminal_retry_repairs_partial_durable_lifecycle_tail_before_strict_replay() {
    use std::io::Write as _;

    for (kind, label) in [
        (WorkEventKind::Done, "done"),
        (WorkEventKind::Discard, "discard"),
    ] {
        let temp = tempfile::tempdir().expect("tempdir");
        let work_items_path = temp.path().join("project-state/works.json");
        let shared_events_path = temp.path().join("shared/events.jsonl");
        let close_events_path = temp.path().join("local/work-events-closed.jsonl");
        let started_at = "2026-07-16T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let closed_at = "2026-07-16T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let retry_at = "2026-07-16T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let work_id = format!("work-partial-durable-{label}");
        let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, started_at);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();

        let mut durable = WorkEvent::new(kind, &work_id, closed_at);
        durable.id = format!("evt-partial-durable-{label}");
        if kind == WorkEventKind::Done {
            durable.status_category = Some(WorkspaceStatusCategory::Done);
        }
        append_workspace_work_event_to_path(&close_events_path, &durable).unwrap();
        let mut close_log = std::fs::OpenOptions::new()
            .append(true)
            .open(&close_events_path)
            .unwrap();
        close_log.write_all(br#"{"id":"partial-tail"#).unwrap();
        close_log.sync_all().unwrap();
        drop(close_log);

        let emitted = match kind {
            WorkEventKind::Done => emit_workspace_done_event_if_absent_paths(
                &work_items_path,
                &close_events_path,
                &work_id,
                retry_at,
            ),
            WorkEventKind::Discard => emit_workspace_discard_event_if_absent_paths(
                &work_items_path,
                &close_events_path,
                &work_id,
                retry_at,
            ),
            _ => unreachable!(),
        }
        .expect("retry must repair a partial lifecycle tail before strict replay");

        assert!(!emitted, "retry must reuse the durable {label} event");
        let projection = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .unwrap();
        assert!(item.is_terminal());
        assert_eq!(item.discarded, kind == WorkEventKind::Discard);

        let repaired = std::fs::read(&close_events_path).unwrap();
        assert_eq!(repaired.last(), Some(&b'\n'));
        let durable_events = repaired
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice::<WorkEvent>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(durable_events.len(), 1, "retry must not duplicate {label}");
        assert_eq!(durable_events[0].id, durable.id);
    }
}

#[test]
fn terminal_emit_waiting_for_lock_does_not_recreate_a_removed_target() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let shared_events_path = temp.path().join("shared/events.jsonl");
    let close_events_path = temp.path().join("local/work-events-closed.jsonl");
    let now = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut start = WorkEvent::new(WorkEventKind::Start, "work-removed", now);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(work_items_path.with_extension("lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let works = work_items_path.clone();
    let closes = close_events_path.clone();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        emit_workspace_done_event_if_absent_paths(
            &works,
            &closes,
            "work-removed",
            now + time::Duration::minutes(1),
        )
    });
    started_rx.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    save_workspace_work_items_projection_to_path(
        &work_items_path,
        &WorkItemsProjection::empty(now),
    )
    .unwrap();
    FileExt::unlock(&lock).unwrap();

    assert!(!handle.join().unwrap().unwrap());
    let projection = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    assert!(projection.work_items.is_empty());
    assert!(!close_events_path.exists());
}

#[test]
fn session_terminal_resolution_waits_for_lock_and_uses_latest_assignment() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let state_dir = temp.path().join("project-state");
    let current_path = state_dir.join("current.json");
    let work_items_path = state_dir.join("works.json");
    let shared_events_path = temp.path().join("shared/events.jsonl");
    let close_events_path = state_dir.join("work-events-closed.jsonl");
    let started_at = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let closed_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let session_id = "session-assignment-race";

    for work_id in ["work-assignment-a", "work-assignment-b"] {
        let mut start = WorkEvent::new(WorkEventKind::Start, work_id, started_at);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();
    }

    let mut current = WorkspaceProjection::default_for_project(temp.path());
    current
        .agents
        .push(assigned_agent(session_id, "codex", "work-assignment-a"));
    save_workspace_projection_to_path(&current_path, &current).unwrap();

    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(work_items_path.with_extension("lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();

    let current_for_thread = current_path.clone();
    let works_for_thread = work_items_path.clone();
    let closes_for_thread = close_events_path.clone();
    let handle = std::thread::spawn(move || {
        emit_workspace_done_event_for_session_paths(
            &current_for_thread,
            &works_for_thread,
            &closes_for_thread,
            session_id,
            "work-session-assignment-race",
            closed_at,
        )
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "session resolution must wait for the Work transaction lock"
    );

    current.agents.clear();
    current
        .agents
        .push(assigned_agent(session_id, "codex", "work-assignment-b"));
    let bytes = serde_json::to_vec_pretty(&current).unwrap();
    write_atomic(&current_path, &bytes).unwrap();
    FileExt::unlock(&lock).unwrap();

    assert!(handle.join().unwrap().unwrap());
    let projection = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    let work_a = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-assignment-a")
        .unwrap();
    let work_b = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-assignment-b")
        .unwrap();
    assert!(!work_a.is_terminal());
    assert!(work_b.is_terminal());
}

#[test]
fn session_terminal_resolution_waits_for_split_current_assignment_lock() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("work-event-state/works.json");
    let shared_events_path = temp.path().join("shared/events.jsonl");
    let close_events_path = temp
        .path()
        .join("work-event-state/work-events-closed.jsonl");
    let started_at = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let closed_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let session_id = "session-split-assignment-race";

    for work_id in ["work-split-assignment-a", "work-split-assignment-b"] {
        let mut start = WorkEvent::new(WorkEventKind::Start, work_id, started_at);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();
    }

    let mut current = WorkspaceProjection::default_for_project(temp.path());
    current.agents.push(assigned_agent(
        session_id,
        "codex",
        "work-split-assignment-a",
    ));
    save_workspace_projection_to_path(&current_path, &current).unwrap();

    let current_lock_path = current_path.with_file_name("works.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(current_lock_path)
        .unwrap();
    lock.lock_exclusive().unwrap();

    let current_for_thread = current_path.clone();
    let works_for_thread = work_items_path.clone();
    let closes_for_thread = close_events_path.clone();
    let handle = std::thread::spawn(move || {
        emit_workspace_done_event_for_session_paths(
            &current_for_thread,
            &works_for_thread,
            &closes_for_thread,
            session_id,
            "work-session-split-assignment-race",
            closed_at,
        )
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "split-root completion must wait for the current assignment writer"
    );

    current.agents.clear();
    current.agents.push(assigned_agent(
        session_id,
        "codex",
        "work-split-assignment-b",
    ));
    let bytes = serde_json::to_vec_pretty(&current).unwrap();
    write_atomic(&current_path, &bytes).unwrap();
    FileExt::unlock(&lock).unwrap();

    assert!(handle.join().unwrap().unwrap());
    let projection = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    assert!(!projection
        .work_items
        .iter()
        .find(|item| item.id == "work-split-assignment-a")
        .unwrap()
        .is_terminal());
    assert!(projection
        .work_items
        .iter()
        .find(|item| item.id == "work-split-assignment-b")
        .unwrap()
        .is_terminal());
}

#[test]
fn session_terminal_wrappers_close_canonical_work_items() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let started_at = "2026-07-16T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let closed_at = "2026-07-16T08:00:00Z".parse::<UtcTimestamp>().unwrap();

    for (kind, label) in [
        (WorkEventKind::Done, "done"),
        (WorkEventKind::Discard, "discard"),
    ] {
        let repo = temp.path().join(format!("repo-{label}"));
        std::fs::create_dir_all(&repo).unwrap();
        let canonical = gwt_workspace_work_items_path_for_repo_path(&repo);
        let legacy = gwt_workspace_work_items_path_for_repo_path(&repo);
        let close_events = gwt_workspace_work_events_closed_path_for_repo_path(&repo);
        let work_id = format!("work-legacy-first-{label}");
        let session_id = format!("session-legacy-first-{label}");
        let mut projection = WorkItemsProjection::empty(started_at);
        let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, started_at);
        start.agent_session_id = Some(session_id.clone());
        start.status_category = Some(WorkspaceStatusCategory::Active);
        projection.apply_event(start);
        save_workspace_work_items_projection_to_path(&legacy, &projection).unwrap();
        assert!(canonical.exists());

        let emitted = match kind {
            WorkEventKind::Done => emit_workspace_done_event_for_session(
                &repo,
                &repo,
                &session_id,
                &work_id,
                closed_at,
            ),
            WorkEventKind::Discard => emit_workspace_discard_event_for_session(
                &repo,
                &repo,
                &session_id,
                &work_id,
                closed_at,
            ),
            _ => unreachable!(),
        }
        .unwrap();

        assert!(emitted, "first {label} call must close the canonical Work");
        let migrated = load_workspace_work_items_from_path(&canonical)
            .unwrap()
            .expect("canonical Work must remain");
        let item = migrated
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("migrated Work");
        assert!(item.is_terminal());
        assert_eq!(item.discarded, kind == WorkEventKind::Discard);
        let terminal_events = std::fs::read_to_string(&close_events)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<WorkEvent>(line).unwrap())
            .filter(|event| event.kind == kind && event.work_item_id == work_id)
            .count();
        assert_eq!(terminal_events, 1, "first {label} call emits once");
    }
}

#[test]
fn session_terminal_outcome_classifies_assigned_work_under_the_dual_lock() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("work-state/works.json");
    let events_path = temp.path().join("work-state/work-events-closed.jsonl");
    let shared_events_path = temp.path().join("shared/events.jsonl");
    let now = "2026-07-16T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let session_id = "session-terminal-outcome";

    let mut current = WorkspaceProjection::default_for_project(temp.path());
    current
        .agents
        .push(assigned_agent(session_id, "codex", "work-assigned-missing"));
    save_workspace_projection_to_path(&current_path, &current).unwrap();
    assert_eq!(
        emit_workspace_done_event_for_session_outcome_paths(
            &current_path,
            &work_items_path,
            &events_path,
            session_id,
            "work-session-terminal-outcome",
            now,
        )
        .unwrap(),
        WorkspaceTerminalEventOutcome::AssignedWorkMissing("work-assigned-missing".to_string())
    );

    for work_id in ["work-matching", "work-wrong", "work-ambiguous"] {
        let mut start = WorkEvent::new(WorkEventKind::Start, work_id, now);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event_paths(&work_items_path, &shared_events_path, start).unwrap();
    }
    current.agents.clear();
    current
        .agents
        .push(assigned_agent(session_id, "codex", "work-matching"));
    save_workspace_projection_to_path(&current_path, &current).unwrap();
    emit_workspace_done_event_if_absent_paths(&work_items_path, &events_path, "work-matching", now)
        .unwrap();
    assert_eq!(
        emit_workspace_done_event_for_session_outcome_paths(
            &current_path,
            &work_items_path,
            &events_path,
            session_id,
            "legacy",
            now,
        )
        .unwrap(),
        WorkspaceTerminalEventOutcome::AlreadyMatching
    );

    current.agents.clear();
    current
        .agents
        .push(assigned_agent(session_id, "codex", "work-wrong"));
    save_workspace_projection_to_path(&current_path, &current).unwrap();
    emit_workspace_discard_event_if_absent_paths(&work_items_path, &events_path, "work-wrong", now)
        .unwrap();
    assert_eq!(
        emit_workspace_done_event_for_session_outcome_paths(
            &current_path,
            &work_items_path,
            &events_path,
            session_id,
            "legacy",
            now,
        )
        .unwrap(),
        WorkspaceTerminalEventOutcome::WrongTerminal
    );

    let mut works = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    let ambiguous = works
        .work_items
        .iter_mut()
        .find(|item| item.id == "work-ambiguous")
        .unwrap();
    ambiguous.status_category = WorkspaceStatusCategory::Done;
    ambiguous.discarded = true;
    save_workspace_work_items_projection_to_path(&work_items_path, &works).unwrap();
    current.agents.clear();
    current
        .agents
        .push(assigned_agent(session_id, "codex", "work-ambiguous"));
    save_workspace_projection_to_path(&current_path, &current).unwrap();
    assert_eq!(
        emit_workspace_done_event_for_session_outcome_paths(
            &current_path,
            &work_items_path,
            &events_path,
            session_id,
            "legacy",
            now,
        )
        .unwrap(),
        WorkspaceTerminalEventOutcome::AmbiguousTerminal
    );
}

#[test]
fn concurrent_done_and_discard_append_only_one_terminal_event() {
    use fs2::FileExt;
    use std::sync::{Arc, Barrier};

    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("project-state/work-events-closed.jsonl");
    let started_at = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let closed_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut start = WorkEvent::new(WorkEventKind::Start, "work-racing-close", started_at);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, start).unwrap();

    let lock_path = work_items_path.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .unwrap();
    lock.lock_exclusive().unwrap();

    let barrier = Arc::new(Barrier::new(3));
    let works = Arc::new(work_items_path.clone());
    let events = Arc::new(events_path.clone());
    let (done_result, discard_result) = std::thread::scope(|scope| {
        let done_barrier = Arc::clone(&barrier);
        let done_works = Arc::clone(&works);
        let done_events = Arc::clone(&events);
        let done = scope.spawn(move || {
            done_barrier.wait();
            emit_workspace_done_event_if_absent_paths(
                &done_works,
                &done_events,
                "work-racing-close",
                closed_at,
            )
            .unwrap()
        });
        let discard_barrier = Arc::clone(&barrier);
        let discard_works = Arc::clone(&works);
        let discard_events = Arc::clone(&events);
        let discard = scope.spawn(move || {
            discard_barrier.wait();
            emit_workspace_discard_event_if_absent_paths(
                &discard_works,
                &discard_events,
                "work-racing-close",
                closed_at,
            )
            .unwrap()
        });
        barrier.wait();
        std::thread::sleep(std::time::Duration::from_millis(100));
        FileExt::unlock(&lock).unwrap();
        (done.join().unwrap(), discard.join().unwrap())
    });

    assert_eq!(usize::from(done_result) + usize::from(discard_result), 1);
    let terminal_lines = std::fs::read_to_string(&events_path)
        .unwrap()
        .lines()
        .filter(|line| line.contains("\"kind\":\"done\"") || line.contains("\"kind\":\"discard\""))
        .count();
    assert_eq!(terminal_lines, 1);
}

#[test]
fn work_event_batch_appends_and_projects_pause_with_all_board_refs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("project-state/work-events-closed.jsonl");
    let now = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut pause = WorkEvent::new(WorkEventKind::Pause, "work-batch", now);
    pause.id = "evt-pause-batch".to_string();
    let mut first_ref = WorkEvent::new(WorkEventKind::Update, "work-batch", now);
    first_ref.id = "evt-board-first".to_string();
    first_ref.board_entry_id = Some("board-first".to_string());
    let mut second_ref = WorkEvent::new(WorkEventKind::Update, "work-batch", now);
    second_ref.id = "evt-board-second".to_string();
    second_ref.board_entry_id = Some("board-second".to_string());

    record_workspace_work_events_paths(
        &work_items_path,
        &events_path,
        vec![first_ref, second_ref, pause],
    )
    .unwrap();

    let lines = std::fs::read_to_string(&events_path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].contains("evt-board-first"));
    assert!(lines[1].contains("evt-board-second"));
    assert!(lines[2].contains("evt-pause-batch"));
    let projection = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-batch")
        .unwrap();
    assert_eq!(item.status_category, WorkspaceStatusCategory::Idle);
    assert_eq!(item.board_refs, vec!["board-first", "board-second"]);
}

#[test]
fn rejected_pause_rejects_the_entire_board_reference_batch() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let shared_events_path = temp.path().join("shared/events.jsonl");
    let close_events_path = temp.path().join("local/work-events-closed.jsonl");
    let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
    owner.agent_session_id = Some("session-owner".to_string());
    owner.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("feature/owner".to_string()),
        worktree_path: Some("/repo/feature/owner".into()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    record_workspace_work_event_paths(&work_items_path, &shared_events_path, owner).unwrap();
    let mut target = WorkEvent::new(WorkEventKind::Start, "work-target", t0);
    target.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("feature/target".to_string()),
        worktree_path: Some("/repo/feature/target".into()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    record_workspace_work_event_paths(&work_items_path, &shared_events_path, target).unwrap();
    let before = std::fs::read(&work_items_path).unwrap();

    record_workspace_work_paused_event_paths(
        &work_items_path,
        &close_events_path,
        "work-target",
        Some("Rejected pause"),
        None,
        None,
        &["board-orphan".to_string()],
        Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/target".to_string()),
            worktree_path: Some("/repo/feature/target".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        }),
        Some("session-owner"),
        t1,
    )
    .unwrap();

    assert_eq!(std::fs::read(&work_items_path).unwrap(), before);
    assert!(
        !close_events_path.exists(),
        "a rejected Pause must not leave orphan Board refs"
    );
}

/// Issue #8121: a Pause used to rewrite every Board ref the Work ever had, so
/// the close log grew by the whole list on each stop.
#[test]
fn pause_records_only_board_refs_the_work_does_not_hold_yet() {
    use super::work_items::MAX_WORK_BOARD_REFS;

    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("local/works.json");
    let close_events_path = temp.path().join("local/work-events-closed.jsonl");
    let at = |hour: u8| {
        format!("2026-12-07T{hour:02}:00:00Z")
            .parse::<UtcTimestamp>()
            .unwrap()
    };
    let refs = (0..MAX_WORK_BOARD_REFS + 10)
        .map(|index| format!("board-{index:03}"))
        .collect::<Vec<_>>();
    let pause = |board_refs: &[String], updated_at| {
        record_workspace_work_paused_event_paths(
            &work_items_path,
            &close_events_path,
            "work-paused",
            Some("Paused"),
            None,
            None,
            board_refs,
            None,
            Some("session-paused"),
            updated_at,
        )
        .expect("record paused event");
    };
    let recorded = || {
        let events =
            read_machine_local_workspace_work_events_from_path_read_only(&close_events_path)
                .expect("close log");
        let pauses = events
            .iter()
            .filter(|event| event.kind == WorkEventKind::Pause)
            .count();
        let refs = events
            .into_iter()
            .filter_map(|event| event.board_entry_id)
            .collect::<Vec<_>>();
        (pauses, refs)
    };

    pause(&refs, at(1));
    assert_eq!(
        recorded(),
        (1, refs[10..].to_vec()),
        "only the window a Work retains is recorded"
    );

    pause(&refs, at(2));
    assert_eq!(
        recorded(),
        (2, refs[10..].to_vec()),
        "an unchanged list adds the Pause alone"
    );

    let mut grown = refs.clone();
    grown.push("board-new".to_string());
    pause(&grown, at(3));
    let (pauses, rows) = recorded();
    assert_eq!(pauses, 3);
    assert_eq!(rows.len(), MAX_WORK_BOARD_REFS + 1);
    assert_eq!(rows.last().map(String::as_str), Some("board-new"));

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load work items")
        .expect("work items present");
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-paused")
        .expect("paused work item");
    assert_eq!(
        item.board_refs.last().map(String::as_str),
        Some("board-new")
    );
    assert!(item.board_refs.iter().any(|value| value == "board-059"));
}

#[test]
fn auto_done_emit_helper_appends_once_after_explicit_reopen() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let started_at = "2026-07-15T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let first_done_at = "2026-07-15T02:00:00Z".parse::<UtcTimestamp>().unwrap();
    let reopened_at = "2026-07-15T03:00:00Z".parse::<UtcTimestamp>().unwrap();
    let second_done_at = "2026-07-15T04:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut start = WorkEvent::new(WorkEventKind::Start, "wi-reopened", started_at);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, start).unwrap();
    assert!(emit_workspace_done_event_if_absent_paths(
        &work_items_path,
        &events_path,
        "wi-reopened",
        first_done_at,
    )
    .unwrap());

    let mut reopen = WorkEvent::new(WorkEventKind::Resume, "wi-reopened", reopened_at);
    reopen.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, reopen).unwrap();

    assert!(emit_workspace_done_event_if_absent_paths(
        &work_items_path,
        &events_path,
        "wi-reopened",
        second_done_at,
    )
    .unwrap());
    assert!(!emit_workspace_done_event_if_absent_paths(
        &work_items_path,
        &events_path,
        "wi-reopened",
        second_done_at + time::Duration::minutes(1),
    )
    .unwrap());

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "wi-reopened")
        .unwrap();
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.completed_at, Some(second_done_at));
    assert_eq!(
        item.events
            .iter()
            .filter(|event| event.kind == WorkEventKind::Done)
            .count(),
        2
    );
}

#[test]
fn retroactive_auto_done_scan_marks_eligible_merged_work_branch_workitems() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let started_at = "2026-05-13T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let now = "2026-05-13T09:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut eligible = WorkEvent::new(WorkEventKind::Start, "wi-eligible", started_at);
    eligible.status_category = Some(WorkspaceStatusCategory::Active);
    eligible.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/20260513-0100".to_string()),
        worktree_path: None,
        pr_number: Some(1),
        pr_url: None,
        pr_state: Some("merged".to_string()),
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, eligible)
        .expect("record eligible start");

    let mut non_work = WorkEvent::new(WorkEventKind::Start, "wi-non-work-branch", started_at);
    non_work.status_category = Some(WorkspaceStatusCategory::Active);
    non_work.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("feature/manual".to_string()),
        worktree_path: None,
        pr_number: Some(2),
        pr_url: None,
        pr_state: Some("merged".to_string()),
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, non_work)
        .expect("record non-work start");

    let mut not_merged = WorkEvent::new(WorkEventKind::Start, "wi-not-merged", started_at);
    not_merged.status_category = Some(WorkspaceStatusCategory::Active);
    not_merged.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/20260513-0200".to_string()),
        worktree_path: None,
        pr_number: Some(3),
        pr_url: None,
        pr_state: Some("open".to_string()),
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, not_merged)
        .expect("record not-merged start");

    let count =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, now)
            .expect("retroactive scan");
    assert_eq!(count, 1, "only the eligible WorkItem must be auto-Done'd");

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load work items")
        .expect("work items");
    let eligible_item = projection
        .work_items
        .iter()
        .find(|item| item.id == "wi-eligible")
        .expect("eligible item");
    assert_eq!(eligible_item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(eligible_item.completed_at, Some(now));

    let non_work_item = projection
        .work_items
        .iter()
        .find(|item| item.id == "wi-non-work-branch")
        .expect("non-work item");
    assert_eq!(
        non_work_item.status_category,
        WorkspaceStatusCategory::Active,
        "non-work/ branch must not be auto-Done'd",
    );

    let not_merged_item = projection
        .work_items
        .iter()
        .find(|item| item.id == "wi-not-merged")
        .expect("not-merged item");
    assert_eq!(
        not_merged_item.status_category,
        WorkspaceStatusCategory::Active,
        "WorkItem without merged PR must not be auto-Done'd",
    );
}

#[test]
fn retroactive_auto_done_scan_is_idempotent_across_invocations() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let started_at = "2026-05-13T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let first_run = "2026-05-13T09:00:00Z".parse::<UtcTimestamp>().unwrap();
    let second_run = "2026-05-13T10:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut eligible = WorkEvent::new(WorkEventKind::Start, "wi-twice", started_at);
    eligible.status_category = Some(WorkspaceStatusCategory::Active);
    eligible.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/20260513-0100".to_string()),
        worktree_path: None,
        pr_number: Some(7),
        pr_url: None,
        pr_state: Some("merged".to_string()),
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, eligible)
        .expect("record start");

    let first =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, first_run)
            .expect("first scan");
    let second =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, second_run)
            .expect("second scan");

    assert_eq!(first, 1, "first scan must emit Done");
    assert_eq!(second, 0, "second scan must be noop");

    let events_text = std::fs::read_to_string(&events_path).expect("read events");
    let done_lines = events_text
        .lines()
        .filter(|line| line.contains("\"kind\":\"done\"") && line.contains("wi-twice"))
        .count();
    assert_eq!(done_lines, 1);
}

// work-session-continuation FR-386: a merge that was recorded before the Work
// was reopened must not close it again on the next startup.
#[test]
fn retroactive_auto_done_scan_keeps_work_resumed_after_its_merge() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let at = |hour: u32| {
        format!("2026-05-13T{hour:02}:00:00Z")
            .parse::<UtcTimestamp>()
            .unwrap()
    };
    let project_root = temp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("create repo");
    let mut current = WorkspaceProjection::default_for_project(&project_root);
    current.id = "wi-reopened-after-merge".to_string();
    current.git_details = Some(GitDetails {
        branch: Some("work/20260513-0100".to_string()),
        worktree_path: None,
        base_branch: None,
        pr_number: Some(1),
        pr_state: Some("MERGED".to_string()),
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: at(1),
    });
    save_workspace_projection_to_path(&current_path, &current).expect("save current");

    let mut start = WorkEvent::new(WorkEventKind::Start, "wi-reopened-after-merge", at(1));
    start.status_category = Some(WorkspaceStatusCategory::Active);
    start.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/20260513-0100".to_string()),
        worktree_path: None,
        pr_number: Some(1),
        pr_url: None,
        pr_state: Some("MERGED".to_string()),
    });
    let mut done = WorkEvent::new(WorkEventKind::Done, "wi-reopened-after-merge", at(2));
    done.status_category = Some(WorkspaceStatusCategory::Done);
    let mut resume = WorkEvent::new(WorkEventKind::Resume, "wi-reopened-after-merge", at(3));
    resume.status_category = Some(WorkspaceStatusCategory::Active);
    for event in [start, done, resume] {
        record_workspace_work_event_paths(&work_items_path, &events_path, event)
            .expect("record event");
    }

    let count =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, at(9))
            .expect("scan");

    assert_eq!(count, 0, "neither source may close the reopened Work");
    let works = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("work items");
    assert_eq!(
        works.work_items[0].status_category,
        WorkspaceStatusCategory::Active
    );
}

// The shared current projection can hold Work B's id next to Work A's branch.
#[test]
fn auto_done_ignores_git_details_that_belong_to_another_work() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let started_at = "2026-05-13T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let now = "2026-05-13T09:00:00Z".parse::<UtcTimestamp>().unwrap();
    let project_root = temp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("create repo");
    let mut current = WorkspaceProjection::default_for_project(&project_root);
    current.id = "wi-b".to_string();
    current.git_details = Some(GitDetails {
        branch: Some("work/a".to_string()),
        worktree_path: None,
        base_branch: None,
        pr_number: Some(1),
        pr_state: Some("MERGED".to_string()),
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: started_at,
    });
    save_workspace_projection_to_path(&current_path, &current).expect("save current");
    let mut start = WorkEvent::new(WorkEventKind::Start, "wi-b", started_at);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    start.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/b".to_string()),
        worktree_path: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, start).expect("seed start");

    let scanned =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, now)
            .expect("scan");
    let cleaned = emit_workspace_done_event_for_branch_paths(
        &current_path,
        &work_items_path,
        &events_path,
        "work/a",
        now,
    )
    .expect("cleanup");

    assert_eq!((scanned, cleaned), (0, false));
    let works = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("work items");
    assert_eq!(
        works.work_items[0].status_category,
        WorkspaceStatusCategory::Active
    );
}

// SPEC-2359 US-37 / T-241: cleanup hook auto-done by branch match.

#[test]
fn emit_workspace_done_event_for_branch_emits_done_when_branch_matches() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let now = "2026-05-13T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let project_root = temp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("create repo");

    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = "wi-cleanup-target".to_string();
    projection.git_details = Some(GitDetails {
        branch: Some("work/auto-done-branch".to_string()),
        worktree_path: None,
        base_branch: Some("origin/develop".to_string()),
        pr_number: None,
        pr_state: None,
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: now,
    });
    save_workspace_projection_to_path(&current_path, &projection).expect("save projection");

    let mut start = WorkEvent::new(
        WorkEventKind::Start,
        "wi-cleanup-target",
        "2026-05-13T01:00:00Z".parse::<UtcTimestamp>().unwrap(),
    );
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, start).expect("seed start");

    let emitted = emit_workspace_done_event_for_branch_paths(
        &current_path,
        &work_items_path,
        &events_path,
        "work/auto-done-branch",
        now,
    )
    .expect("emit");
    assert!(emitted, "branch match must trigger Done emit");

    let work_items = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("work items");
    let item = work_items
        .work_items
        .iter()
        .find(|item| item.id == "wi-cleanup-target")
        .expect("item");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.completed_at, Some(now));
}

#[test]
fn emit_workspace_done_event_for_branch_is_noop_when_branch_does_not_match() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let now = "2026-05-13T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let project_root = temp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("create repo");

    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = "wi-different-branch".to_string();
    projection.git_details = Some(GitDetails {
        branch: Some("work/current-branch".to_string()),
        worktree_path: None,
        base_branch: None,
        pr_number: None,
        pr_state: None,
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: now,
    });
    save_workspace_projection_to_path(&current_path, &projection).expect("save projection");

    let mut start = WorkEvent::new(
        WorkEventKind::Start,
        "wi-different-branch",
        "2026-05-13T01:00:00Z".parse::<UtcTimestamp>().unwrap(),
    );
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, start).expect("seed start");

    let emitted = emit_workspace_done_event_for_branch_paths(
        &current_path,
        &work_items_path,
        &events_path,
        "work/different-branch",
        now,
    )
    .expect("emit");
    assert!(!emitted, "non-matching branch must not trigger Done");

    let work_items = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("work items");
    let item = work_items
        .work_items
        .iter()
        .find(|item| item.id == "wi-different-branch")
        .expect("item");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Active);
}

// SPEC-2359 US-37 / T-242: retroactive migration startup robustness.

#[test]
fn retroactive_auto_done_scan_returns_zero_when_work_items_file_missing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let now = "2026-05-13T12:00:00Z".parse::<UtcTimestamp>().unwrap();

    assert!(!work_items_path.exists());
    assert!(!current_path.exists());
    let count =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, now)
            .expect("scan with missing files must not error");
    assert_eq!(count, 0);
    assert!(
        !events_path.exists(),
        "missing inputs must skip without writing events"
    );
}

// SPEC-2359 US-37 / FR-119 current.json fallback (upgrade path).

#[test]
fn retroactive_auto_done_scan_emits_done_from_current_projection_when_work_items_missing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let now = "2026-05-13T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let project_root = temp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("create repo");

    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = "wi-current-merged".to_string();
    projection.git_details = Some(GitDetails {
        branch: Some("work/20260513-0100".to_string()),
        worktree_path: None,
        base_branch: Some("origin/develop".to_string()),
        pr_number: Some(42),
        pr_state: Some("MERGED".to_string()),
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: now,
    });
    save_workspace_projection_to_path(&current_path, &projection).expect("save projection");

    let count =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, now)
            .expect("scan");
    assert_eq!(
        count, 1,
        "current.json with merged work/* + start_work must trigger one Done emit",
    );

    let work_items = load_workspace_work_items_from_path(&work_items_path)
        .expect("load work items")
        .expect("work items projection created via emit");
    let item = work_items
        .work_items
        .iter()
        .find(|item| item.id == "wi-current-merged")
        .expect("WorkItem created from emit");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.completed_at, Some(now));

    let second =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, now)
            .expect("second scan");
    assert_eq!(
        second, 0,
        "second scan must be noop after Done event exists"
    );
}

#[test]
fn retroactive_auto_done_scan_skips_current_projection_without_start_work_flag() {
    let temp = tempfile::tempdir().expect("tempdir");
    let current_path = temp.path().join("project-state/current.json");
    let work_items_path = temp.path().join("project-state/works.json");
    let events_path = temp.path().join("workspace/work_events.jsonl");
    let now = "2026-05-13T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let project_root = temp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("create repo");

    let mut projection = WorkspaceProjection::default_for_project(&project_root);
    projection.id = "wi-manual-branch".to_string();
    projection.git_details = Some(GitDetails {
        branch: Some("work/20260513-0200".to_string()),
        worktree_path: None,
        base_branch: None,
        pr_number: Some(43),
        pr_state: Some("merged".to_string()),
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: false,
        created_at: now,
    });
    save_workspace_projection_to_path(&current_path, &projection).expect("save projection");

    let count =
        retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, now)
            .expect("scan");
    assert_eq!(
        count, 0,
        "non-start_work workspaces must be excluded from current.json fallback",
    );
    assert!(
        !events_path.exists(),
        "no work_events should be written for ineligible current projection",
    );
}

fn make_stale_projection(updated_at: UtcTimestamp) -> WorkspaceProjection {
    let mut projection = WorkspaceProjection::default_for_project("/repo");
    projection.updated_at = updated_at;
    projection
}

#[test]
fn stale_reason_returns_none_for_fresh_active_workspace() {
    let now = UtcTimestamp::now();
    let projection = make_stale_projection(now);
    let config = WorkspaceRetentionConfig::default();
    assert_eq!(
        workspace_projection_stale_reason(&projection, &config, now),
        None,
    );
}

#[test]
fn stale_reason_detects_missing_worktree() {
    let now = UtcTimestamp::now();
    let mut projection = make_stale_projection(now);
    projection.git_details = Some(GitDetails {
        branch: Some("work/test".to_string()),
        worktree_path: Some(PathBuf::from(
            "/nonexistent/path/__stale_reason_should_not_exist_xyz__",
        )),
        base_branch: None,
        pr_number: None,
        pr_state: None,
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: now,
    });
    let config = WorkspaceRetentionConfig::default();
    assert_eq!(
        workspace_projection_stale_reason(&projection, &config, now),
        Some(StaleReason::WorktreeMissing),
    );
}

#[test]
fn stale_reason_detects_pr_merged_via_git_details() {
    let now = UtcTimestamp::now();
    let mut projection = make_stale_projection(now);
    projection.git_details = Some(GitDetails {
        branch: Some("work/test".to_string()),
        worktree_path: None,
        base_branch: None,
        pr_number: Some(123),
        pr_state: Some("merged".to_string()),
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: now,
    });
    let config = WorkspaceRetentionConfig::default();
    assert_eq!(
        workspace_projection_stale_reason(&projection, &config, now),
        Some(StaleReason::PrClosed),
    );
}

#[test]
fn stale_reason_detects_pr_closed_via_linked_prs() {
    let now = UtcTimestamp::now();
    let mut projection = make_stale_projection(now);
    projection.linked_prs.push(WorkspacePrLink {
        number: 456,
        title: None,
        url: None,
        state: Some("Closed".to_string()),
    });
    let config = WorkspaceRetentionConfig::default();
    assert_eq!(
        workspace_projection_stale_reason(&projection, &config, now),
        Some(StaleReason::PrClosed),
    );
}

#[test]
fn stale_reason_detects_time_threshold() {
    let now = UtcTimestamp::now();
    let projection = make_stale_projection(now - time::Duration::days(40));
    let config = WorkspaceRetentionConfig::default();
    assert_eq!(
        workspace_projection_stale_reason(&projection, &config, now),
        Some(StaleReason::TimeThreshold),
    );
}

#[test]
fn stale_reason_returns_compound_when_multiple_conditions_hold() {
    let now = UtcTimestamp::now();
    let mut projection = make_stale_projection(now - time::Duration::days(40));
    projection.git_details = Some(GitDetails {
        branch: Some("work/test".to_string()),
        worktree_path: None,
        base_branch: None,
        pr_number: Some(789),
        pr_state: Some("merged".to_string()),
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: now,
    });
    let config = WorkspaceRetentionConfig::default();
    assert_eq!(
        workspace_projection_stale_reason(&projection, &config, now),
        Some(StaleReason::Compound),
    );
}

#[test]
fn workspace_retention_config_default_uses_30_60_days() {
    let config = WorkspaceRetentionConfig::default();
    assert_eq!(config.archive_after_days, 30);
    assert_eq!(config.delete_after_archive_days, 60);
}

#[test]
fn stale_reason_as_str_matches_snake_case_serde() {
    assert_eq!(StaleReason::WorktreeMissing.as_str(), "worktree_missing");
    assert_eq!(StaleReason::PrClosed.as_str(), "pr_closed");
    assert_eq!(StaleReason::TimeThreshold.as_str(), "time_threshold");
    assert_eq!(StaleReason::Compound.as_str(), "compound");
}

fn write_projection_at(workspace_dir: &Path, projection: &WorkspaceProjection) {
    std::fs::create_dir_all(workspace_dir).expect("create workspace dir");
    let current = workspace_dir.join("current.json");
    save_workspace_projection_to_path(&current, projection).expect("save projection");
}

fn make_classify_projection(
    id: &str,
    project_root: &Path,
    updated_at: UtcTimestamp,
    lifecycle: WorkspaceLifecycleStage,
) -> WorkspaceProjection {
    let mut projection = WorkspaceProjection::default_for_project(project_root);
    projection.id = id.to_string();
    projection.updated_at = updated_at;
    projection.lifecycle_stage = lifecycle;
    projection
}

#[test]
fn classify_workspace_projections_rejects_invalid_canonical_before_legacy() {
    for unreadable_directory in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path().join("project");
        let canonical = project_dir.join("project-state/current.json");
        std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
        if unreadable_directory {
            std::fs::create_dir(&canonical).unwrap();
        } else {
            std::fs::write(&canonical, b"{broken canonical").unwrap();
        }
        let legacy = project_dir.join("workspace/current.json");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy,
            serde_json::to_vec(&WorkspaceProjection::default_for_project(&project_dir)).unwrap(),
        )
        .unwrap();

        let error = classify_workspace_projections(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            UtcTimestamp::now(),
            |_| false,
        )
        .expect_err("an existing invalid canonical file must not be skipped or replaced by legacy");
        assert!(matches!(error, GwtError::WorkspaceStateLoad(error) if error.path == canonical));
    }
}

#[test]
fn classify_workspace_projections_returns_empty_for_missing_scan_root() {
    let scan_root = PathBuf::from("/nonexistent/projects/scan-root-xyz");
    let now = UtcTimestamp::now();
    let result = classify_workspace_projections(
        &scan_root,
        &WorkspaceRetentionConfig::default(),
        now,
        |_| false,
    )
    .expect("classify projections");
    assert!(result.is_empty());
}

#[test]
fn classify_workspace_projections_classifies_stale_active_as_archive() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let scan_root = tmp.path().to_path_buf();
    let project_dir = scan_root.join("abc123");
    let workspace_dir = project_dir.join("project-state");
    let now = UtcTimestamp::now();
    let projection = make_classify_projection(
        "ws-archive-me",
        &project_dir,
        now - time::Duration::days(40),
        WorkspaceLifecycleStage::Active,
    );
    write_projection_at(&workspace_dir, &projection);

    let result = classify_workspace_projections(
        &scan_root,
        &WorkspaceRetentionConfig::default(),
        now,
        |_| false,
    )
    .expect("classify projections");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].workspace_id, "ws-archive-me");
    assert_eq!(result[0].action, PruneAction::Archive);
    assert_eq!(result[0].stale_reason, Some(StaleReason::TimeThreshold));
}

#[test]
fn classify_workspace_projections_classifies_archived_beyond_threshold_as_delete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let scan_root = tmp.path().to_path_buf();
    let project_dir = scan_root.join("def456");
    let workspace_dir = project_dir.join("project-state");
    let now = UtcTimestamp::now();
    let projection = make_classify_projection(
        "ws-delete-me",
        &project_dir,
        now - time::Duration::days(90),
        WorkspaceLifecycleStage::Archived,
    );
    write_projection_at(&workspace_dir, &projection);

    let result = classify_workspace_projections(
        &scan_root,
        &WorkspaceRetentionConfig::default(),
        now,
        |_| false,
    )
    .expect("classify projections");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].action, PruneAction::Delete);
}

#[test]
fn classify_workspace_projections_skips_archived_too_soon() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let scan_root = tmp.path().to_path_buf();
    let project_dir = scan_root.join("ghi789");
    let workspace_dir = project_dir.join("project-state");
    let now = UtcTimestamp::now();
    let projection = make_classify_projection(
        "ws-keep-archived",
        &project_dir,
        now - time::Duration::days(10),
        WorkspaceLifecycleStage::Archived,
    );
    write_projection_at(&workspace_dir, &projection);

    let result = classify_workspace_projections(
        &scan_root,
        &WorkspaceRetentionConfig::default(),
        now,
        |_| false,
    )
    .expect("classify projections");
    assert_eq!(result.len(), 1);
    assert_eq!(
        result[0].action,
        PruneAction::Skip {
            reason: PruneSkipReason::ArchivedTooSoon,
        }
    );
}

#[test]
fn classify_workspace_projections_skips_active_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let scan_root = tmp.path().to_path_buf();
    let project_dir = scan_root.join("jkl012");
    let workspace_dir = project_dir.join("project-state");
    let now = UtcTimestamp::now();
    let projection = make_classify_projection(
        "ws-active",
        &project_dir,
        now - time::Duration::days(40),
        WorkspaceLifecycleStage::Active,
    );
    write_projection_at(&workspace_dir, &projection);

    let result = classify_workspace_projections(
        &scan_root,
        &WorkspaceRetentionConfig::default(),
        now,
        |_| true, // every workspace has an active session
    )
    .expect("classify projections");
    assert_eq!(result.len(), 1);
    assert_eq!(
        result[0].action,
        PruneAction::Skip {
            reason: PruneSkipReason::ActiveAgent,
        }
    );
}

#[test]
fn apply_prune_plan_refuses_corrupt_state_after_planning() {
    for action in [PruneAction::Archive, PruneAction::Delete] {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path().join("project");
        let state_dir = project_dir.join("project-state");
        write_projection_at(
            &state_dir,
            &WorkspaceProjection::default_for_project(&project_dir),
        );
        let mut plan = classify_workspace_projections(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            UtcTimestamp::now(),
            |_| false,
        )
        .unwrap();
        plan[0].action = action;
        let current = state_dir.join("current.json");
        let before = std::fs::read(&current).unwrap();
        let works = state_dir.join("works.json");
        let broken = b"{broken works after classification";
        std::fs::write(&works, broken).unwrap();

        let error =
            apply_prune_plan(&plan, false).expect_err("prune must revalidate before writing");
        assert!(matches!(error, GwtError::WorkspaceStateLoad(error) if error.path == works));
        assert_eq!(std::fs::read(&current).unwrap(), before);
        assert_eq!(std::fs::read(&works).unwrap(), broken);
    }
}

#[test]
fn apply_prune_plan_deletes_the_projection_and_keeps_every_other_record() {
    for works in [
        Vec::new(),
        vec![seeded_work_item(
            "work-kept",
            None,
            WorkspaceStatusCategory::Active,
            false,
            UtcTimestamp::now(),
        )],
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path().join("project");
        let state_dir = project_dir.join("project-state");
        write_projection_at(
            &state_dir,
            &WorkspaceProjection::default_for_project(&project_dir),
        );
        let has_works = !works.is_empty();
        let works_path = state_dir.join("works.json");
        std::fs::write(
            &works_path,
            serde_json::to_vec(&WorkItemsProjection {
                updated_at: UtcTimestamp::now(),
                work_items: works,
            })
            .unwrap(),
        )
        .unwrap();
        let others = ["issue-monitor.json", "agents.json", "work-events.jsonl"];
        for name in others {
            std::fs::write(state_dir.join(name), name).unwrap();
        }
        let plan = classify_workspace_projections(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            UtcTimestamp::now(),
            |_| false,
        )
        .unwrap();

        let summary = apply_prune_plan(&plan, false).expect("apply prune");

        assert_eq!(summary.deleted, 1);
        assert!(!state_dir.join("current.json").exists());
        assert_eq!(works_path.exists(), has_works, "recorded Works survive");
        for name in others {
            assert_eq!(std::fs::read_to_string(state_dir.join(name)).unwrap(), name);
        }
    }
}

#[test]
fn apply_prune_plan_dry_run_counts_without_filesystem_change() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let scan_root = tmp.path().to_path_buf();
    let project_dir = scan_root.join("dry-run-test");
    let workspace_dir = project_dir.join("project-state");
    let now = UtcTimestamp::now();
    let projection = make_classify_projection(
        "ws-dry",
        &project_dir,
        now - time::Duration::days(40),
        WorkspaceLifecycleStage::Active,
    );
    write_projection_at(&workspace_dir, &projection);

    let plan = classify_workspace_projections(
        &scan_root,
        &WorkspaceRetentionConfig::default(),
        now,
        |_| false,
    )
    .expect("classify projections");
    let summary = apply_prune_plan(&plan, true).expect("dry run summary");
    assert_eq!(summary.archived, 1);
    assert_eq!(summary.deleted, 0);
    assert_eq!(summary.skipped, 0);

    let loaded = load_workspace_projection_from_path(&workspace_dir.join("current.json"))
        .expect("load")
        .expect("present");
    assert_eq!(
        loaded.lifecycle_stage,
        WorkspaceLifecycleStage::Active,
        "dry-run must not mutate lifecycle_stage",
    );
}

#[test]
fn apply_prune_plan_archives_then_deletes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let scan_root = tmp.path().to_path_buf();

    let now = UtcTimestamp::now();
    let archive_dir = scan_root.join("archive-target").join("project-state");
    let archive_projection = make_classify_projection(
        "ws-arch",
        &scan_root.join("archive-target"),
        now - time::Duration::days(40),
        WorkspaceLifecycleStage::Active,
    );
    write_projection_at(&archive_dir, &archive_projection);

    let delete_dir = scan_root.join("delete-target").join("project-state");
    let delete_projection = make_classify_projection(
        "ws-del",
        &scan_root.join("delete-target"),
        now - time::Duration::days(90),
        WorkspaceLifecycleStage::Archived,
    );
    write_projection_at(&delete_dir, &delete_projection);

    let plan = classify_workspace_projections(
        &scan_root,
        &WorkspaceRetentionConfig::default(),
        now,
        |_| false,
    )
    .expect("classify projections");
    let summary = apply_prune_plan(&plan, false).expect("apply prune");
    assert_eq!(summary.archived, 1);
    assert_eq!(summary.deleted, 1);

    let loaded = load_workspace_projection_from_path(&archive_dir.join("current.json"))
        .expect("load")
        .expect("present");
    assert_eq!(loaded.lifecycle_stage, WorkspaceLifecycleStage::Archived);

    assert!(
        !delete_dir.exists(),
        "delete target workspace dir should have been removed",
    );
}

#[test]
fn rebuild_work_items_from_events_recovers_done_after_subsequent_update() {
    // SPEC-2359 US-37: Existing work_items.json files written with the
    // legacy apply_event semantics may show status=active even though
    // work_events.jsonl contains a Done event. Replaying events through
    // the fixed apply_event must restore the Done terminal state.
    let temp = tempfile::tempdir().expect("tempdir");
    let events_path = temp.path().join("work_events.jsonl");
    let work_items_path = temp.path().join("work_items.json");
    let marker_path = temp.path().join("work_items.migration.json");

    let work_item_id = "wi-recovered";
    let t1 = "2026-05-10T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t2 = "2026-05-10T11:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut done_event = WorkEvent::new(WorkEventKind::Done, work_item_id, t1);
    done_event.status_category = Some(WorkspaceStatusCategory::Done);
    done_event.title = Some("Recovered work".to_string());
    append_workspace_work_event_to_path(&events_path, &done_event).expect("append done");
    let update_event = WorkEvent::new(WorkEventKind::Update, work_item_id, t2);
    append_workspace_work_event_to_path(&events_path, &update_event).expect("append update");

    let outcome =
        rebuild_work_items_from_events_paths(&work_items_path, &events_path, &marker_path)
            .expect("rebuild");
    assert_eq!(outcome, WorkItemsRebuildOutcome::Applied);

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("present");
    let item = projection
        .work_items
        .iter()
        .find(|it| it.id == work_item_id)
        .expect("recovered item exists");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.completed_at, Some(t1));

    // Re-running is idempotent (marker prevents rebuild).
    let outcome_again =
        rebuild_work_items_from_events_paths(&work_items_path, &events_path, &marker_path)
            .expect("rebuild idempotent");
    assert_eq!(outcome_again, WorkItemsRebuildOutcome::AlreadyMigrated);
}

#[test]
fn emit_workspace_discard_event_if_absent_is_idempotent_for_terminal_work() {
    // SPEC-2359 Phase W-12 Slice 4 (FR-352): a re-close of an already
    // discarded (or already Done) Work is a noop.
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("work_items.json");
    let events_path = temp.path().join("work_events.jsonl");
    let work_item_id = "wi-discard-idem";
    let t1 = "2026-06-04T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t2 = "2026-06-04T11:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut start = WorkEvent::new(WorkEventKind::Start, work_item_id, t1);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    record_workspace_work_event_paths(&work_items_path, &events_path, start).expect("record start");

    assert!(
        emit_workspace_discard_event_if_absent_paths(
            &work_items_path,
            &events_path,
            work_item_id,
            t2
        )
        .expect("first discard"),
        "first discard appends a new event"
    );
    assert!(
        !emit_workspace_discard_event_if_absent_paths(
            &work_items_path,
            &events_path,
            work_item_id,
            t2
        )
        .expect("second discard"),
        "re-discarding a terminal Work is a noop"
    );

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load")
        .expect("present");
    let item = projection
        .work_items
        .iter()
        .find(|it| it.id == work_item_id)
        .expect("item exists");
    assert!(item.discarded);
    let discard_events = item
        .events
        .iter()
        .filter(|e| e.kind == WorkEventKind::Discard)
        .count();
    assert_eq!(discard_events, 1, "only one Discard event is recorded");
}

#[test]
fn record_workspace_work_event_does_not_persist_rejected_session_conflict() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("work_items.json");
    let events_path = temp.path().join("work_events.jsonl");
    let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
    owner.agent_session_id = Some("session-owner".to_string());
    owner.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/issue-3272".to_string()),
        worktree_path: Some("/repo/work/issue-3272".into()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, owner).expect("record owner");

    let mut target = WorkEvent::new(WorkEventKind::Start, "work-target", t0);
    target.agent_session_id = Some("session-target".to_string());
    target.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("feature/spec-3273".to_string()),
        worktree_path: Some("/repo/feature/spec-3273".into()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, target)
        .expect("record target");

    let before_projection = std::fs::read(&work_items_path).expect("read projection before");
    let before_events = std::fs::read(&events_path).expect("read events before");

    let mut stray = WorkEvent::new(WorkEventKind::Update, "work-target", t1);
    stray.id = "event-rejected-stray".to_string();
    stray.agent_session_id = Some("session-owner".to_string());
    stray.status_category = Some(WorkspaceStatusCategory::Active);
    stray.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("feature/foreign".to_string()),
        worktree_path: Some("/repo/feature/foreign".into()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    record_workspace_work_event_paths(&work_items_path, &events_path, stray)
        .expect("reject stray without failing caller");

    assert_eq!(
        std::fs::read(&work_items_path).expect("read projection after"),
        before_projection,
        "rejected event must not rewrite the projection"
    );
    assert_eq!(
        std::fs::read(&events_path).expect("read events after"),
        before_events,
        "rejected event must not enter the normal event log"
    );
    assert!(!std::fs::read_to_string(&events_path)
        .expect("event log text")
        .contains("event-rejected-stray"));
}

#[test]
fn record_workspace_work_event_does_not_advance_projection_when_append_fails() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let events_path = tmp.path().join("events-as-directory");
    let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = super::WorkItemsProjection::empty(t0);
    projection.apply_event(sample_work_event("work-durable", t0));
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed projection");
    std::fs::create_dir(&events_path).expect("events path directory");
    let before = std::fs::read(&work_items_path).expect("projection bytes");

    let mut done = super::WorkEvent::new(super::WorkEventKind::Done, "work-durable", t1);
    done.status_category = Some(super::WorkspaceStatusCategory::Done);
    let error = super::record_workspace_work_event_paths(&work_items_path, &events_path, done)
        .expect_err("append must fail for a directory path");

    assert!(!error.to_string().is_empty());
    assert_eq!(
        std::fs::read(&work_items_path).expect("projection after failure"),
        before,
        "the durable event log must advance before works.json"
    );
}

#[test]
fn record_workspace_work_event_waits_for_the_projection_transaction_lock() {
    use fs2::FileExt;
    use std::fs::OpenOptions;
    use std::sync::mpsc::TryRecvError;
    use std::time::Duration;

    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let events_path = tmp.path().join("events.jsonl");
    let lock_path = work_items_path.with_extension("lock");
    let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = super::WorkItemsProjection::empty(t0);
    projection.apply_event(sample_work_event("work-locked", t0));
    super::save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed projection");

    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open lock");
    lock.lock_exclusive().expect("hold transaction lock");

    let (tx, rx) = std::sync::mpsc::channel();
    let writer_works = work_items_path.clone();
    let writer_events = events_path.clone();
    let writer = std::thread::spawn(move || {
        let event = sample_work_event("work-locked", t0 + time::Duration::minutes(1));
        tx.send(super::record_workspace_work_event_paths(
            &writer_works,
            &writer_events,
            event,
        ))
        .unwrap();
    });

    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        rx.try_recv().unwrap_err(),
        TryRecvError::Empty,
        "writer must not enter the projection transaction while the lock is held"
    );
    FileExt::unlock(&lock).expect("release transaction lock");
    rx.recv_timeout(Duration::from_secs(2))
        .expect("writer result")
        .expect("writer succeeds after lock release");
    writer.join().expect("writer thread");
}

/// SPEC-2359 Phase W-12 Slice 5a (FR-350): recording a Pause event persists
/// the Work in the history as a non-Done (incomplete) item keyed by the
/// session-derived id, carrying the branch / worktree execution container so
/// the Work surface can render the retained Paused row.
#[test]
fn record_workspace_work_paused_event_retains_incomplete_history_item() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let events_path = temp.path().join("work-events.jsonl");
    let container = WorkspaceExecutionContainerRef {
        branch: Some("work/paused".to_string()),
        worktree_path: Some(temp.path().join("work/paused")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    };

    super::record_workspace_work_paused_event_paths(
        &work_items_path,
        &events_path,
        "work-session-session-paused",
        Some("Paused persistence"),
        Some("agent stopped"),
        Some("SPEC-2359"),
        &["board-1".to_string()],
        Some(container),
        Some("session-paused"),
        UtcTimestamp::now(),
    )
    .expect("record paused event");

    let projection = super::load_workspace_work_items_from_path(&work_items_path)
        .expect("load work items")
        .expect("work items present");
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-session-session-paused")
        .expect("paused work item");
    assert!(item.is_incomplete(), "paused Work must stay non-Done");
    assert_ne!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.completed_at, None);
    assert_eq!(item.title, "Paused persistence");
    assert_eq!(item.execution_containers.len(), 1);
    assert_eq!(
        item.execution_containers[0].branch.as_deref(),
        Some("work/paused")
    );
    assert!(item.board_refs.iter().any(|value| value == "board-1"));
    assert!(item
        .events
        .iter()
        .any(|event| event.kind == WorkEventKind::Pause));
}

#[test]
fn delayed_pause_recorded_after_newer_resume_does_not_regress_active_work() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let events_path = temp.path().join("work-events.jsonl");
    let t0 = UtcTimestamp::now();
    let t1 = t0 + time::Duration::seconds(1);
    let t2 = t0 + time::Duration::seconds(2);
    let work_id = "work-session-delayed-close";

    let mut start = WorkEvent::new(WorkEventKind::Start, work_id, t0);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    start.agent_session_id = Some("delayed-close".to_string());
    super::record_workspace_work_event_paths(&work_items_path, &events_path, start)
        .expect("record initial Work");

    let mut resume = WorkEvent::new(WorkEventKind::Resume, work_id, t2);
    resume.status_category = Some(WorkspaceStatusCategory::Active);
    resume.agent_session_id = Some("delayed-close".to_string());
    super::record_workspace_work_event_paths(&work_items_path, &events_path, resume)
        .expect("record newer Resume");

    // The close worker acquired the Work lock only after Resume landed, but
    // its event time is the close acceptance time. Re-folding by that time
    // must keep the newer generation Active.
    super::record_workspace_work_paused_event_paths(
        &work_items_path,
        &events_path,
        work_id,
        Some("Delayed close"),
        None,
        None,
        &[],
        None,
        Some("delayed-close"),
        t1,
    )
    .expect("record delayed Pause");

    let projection = super::load_workspace_work_items_from_path(&work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems present");
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == work_id)
        .expect("Work item");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Active);
    assert_eq!(item.updated_at, t2);
}

#[test]
fn delayed_pause_batch_keeps_unrelated_newer_update_for_same_work() {
    // PR #3787 review: the superseded-Pause guard keys by Work item, so a
    // batch carrying a genuinely newer Update next to the late Pause must
    // still fold that Update. Only the Pause itself and the Board-ref
    // Updates stamped with it may be dropped from the stored projection.
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let events_path = temp.path().join("work-events.jsonl");
    let t0 = UtcTimestamp::now();
    let t1 = t0 + time::Duration::seconds(1);
    let t2 = t0 + time::Duration::seconds(2);
    let t3 = t0 + time::Duration::seconds(3);
    let work_id = "work-session-delayed-close-batch";

    let mut start = WorkEvent::new(WorkEventKind::Start, work_id, t0);
    start.status_category = Some(WorkspaceStatusCategory::Active);
    start.agent_session_id = Some("delayed-close-batch".to_string());
    super::record_workspace_work_event_paths(&work_items_path, &events_path, start)
        .expect("record initial Work");

    let mut resume = WorkEvent::new(WorkEventKind::Resume, work_id, t2);
    resume.status_category = Some(WorkspaceStatusCategory::Active);
    resume.agent_session_id = Some("delayed-close-batch".to_string());
    super::record_workspace_work_event_paths(&work_items_path, &events_path, resume)
        .expect("record newer Resume");

    let mut board_ref_update = WorkEvent::new(WorkEventKind::Update, work_id, t1);
    board_ref_update.board_entry_id = Some("board-entry-late-close".to_string());
    board_ref_update.agent_session_id = Some("delayed-close-batch".to_string());
    let mut pause = WorkEvent::new(WorkEventKind::Pause, work_id, t1);
    pause.agent_session_id = Some("delayed-close-batch".to_string());
    let mut newer_update = WorkEvent::new(WorkEventKind::Update, work_id, t3);
    newer_update.title = Some("Newer focus".to_string());
    newer_update.agent_session_id = Some("delayed-close-batch".to_string());
    super::record_workspace_work_events_paths(
        &work_items_path,
        &events_path,
        vec![board_ref_update, pause, newer_update],
    )
    .expect("record mixed late-Pause batch");

    let projection = super::load_workspace_work_items_from_path(&work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems present");
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == work_id)
        .expect("Work item");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Active);
    assert_eq!(item.updated_at, t3, "the newer Update must fold");
    assert_eq!(item.title.as_str(), "Newer focus");
    assert!(
        !item
            .board_refs
            .iter()
            .any(|board_ref| board_ref == "board-entry-late-close"),
        "the Board-ref Update stamped with the superseded Pause is skipped"
    );
}

/// Issue #3524 (folded into #3606): two views of the same origin can each hold a
/// worktree on the same branch name. A pre-#3466 store split kept them in
/// separate stores, so they never met; consolidating the stores makes both
/// containers reach one Work item. Container identity therefore has to key on
/// the worktree path whenever both sides carry one — a bare branch match drops
/// the second worktree, and nothing (prune, UI, launch) can reach it again.
#[test]
fn same_branch_in_two_worktrees_keeps_both_execution_containers() {
    let now = UtcTimestamp::now();
    let mut projection = super::WorkItemsProjection::empty(now);

    let mut first = sample_work_event("work-shared-branch", now);
    first.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/shared".to_string()),
        worktree_path: Some(PathBuf::from("/layout-a/work/shared")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(first);

    let mut second = WorkEvent::new(WorkEventKind::Update, "work-shared-branch", now);
    second.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/shared".to_string()),
        worktree_path: Some(PathBuf::from("/layout-b/work/shared")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(second);

    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-shared-branch")
        .expect("work item");
    let paths: Vec<_> = item
        .execution_containers
        .iter()
        .filter_map(|container| container.worktree_path.as_deref())
        .collect();
    assert_eq!(
        paths,
        vec![
            Path::new("/layout-a/work/shared"),
            Path::new("/layout-b/work/shared")
        ],
        "distinct worktrees on one branch are distinct execution containers"
    );
}

/// Issue #3524 (folded into #3606): a container that carries no worktree path
/// still merges into the branch it names. Only two *known and different* paths
/// prove two containers, so an identity-less event must not fan a Work item out
/// into duplicate rows.
#[test]
fn branch_only_container_still_merges_into_the_worktree_container() {
    let now = UtcTimestamp::now();
    let mut projection = super::WorkItemsProjection::empty(now);

    let mut first = sample_work_event("work-branch-merge", now);
    first.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/merge".to_string()),
        worktree_path: Some(PathBuf::from("/layout-a/work/merge")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(first);

    let mut second = WorkEvent::new(WorkEventKind::Update, "work-branch-merge", now);
    second.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/merge".to_string()),
        worktree_path: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(second);

    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-branch-merge")
        .expect("work item");
    assert_eq!(
        item.execution_containers.len(),
        1,
        "a path-less container carries no evidence of a second worktree"
    );
}

/// SPEC-2359 Phase W-12 Slice 5a (FR-350): a Pause event carries no explicit
/// status, so the Done-preservation in `apply_event` keeps an already-closed
/// (Done) Work terminal — agent stop must never reopen a closed Work.
#[test]
fn record_workspace_work_paused_event_does_not_reopen_done_work() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let events_path = temp.path().join("work-events.jsonl");
    let now = UtcTimestamp::now();
    let mut done = WorkEvent::new(WorkEventKind::Done, "work-session-x", now);
    done.status_category = Some(WorkspaceStatusCategory::Done);
    super::record_workspace_work_event_paths(&work_items_path, &events_path, done)
        .expect("record done");

    super::record_workspace_work_paused_event_paths(
        &work_items_path,
        &events_path,
        "work-session-x",
        Some("Closed Work"),
        None,
        None,
        &[],
        None,
        Some("session-x"),
        now + time::Duration::seconds(1),
    )
    .expect("record paused event");

    let projection = super::load_workspace_work_items_from_path(&work_items_path)
        .expect("load work items")
        .expect("work items present");
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-session-x")
        .expect("work item");
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert!(item.completed_at.is_some());
}

// ---------------------------------------------------------------------
// SPEC-2359 Phase W-12 Slice 5b (FR-353 / FR-355 / FR-358): the Work
// event log persistent core is repo-local and git-tracked.
// ---------------------------------------------------------------------

/// Override `gwt_home()` for the duration of a test so the home-side projection
/// writes (works.json, project-state) and the legacy migration sources
/// resolve under an isolated temp directory.
struct ScopedHome {
    _home: crate::test_support::ScopedGwtHome,
}

impl ScopedHome {
    fn set(path: &Path) -> Self {
        Self {
            _home: crate::test_support::ScopedGwtHome::set(path),
        }
    }
}

#[test]
fn current_update_locks_before_read_and_preserves_a_waiting_writer() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("project-state");
    let current = state_dir.join("current.json");
    let journal = state_dir.join("journal.jsonl");
    let project_root = temp.path().join("repo");
    let mut initial = WorkspaceProjection::default_for_project(&project_root);
    initial.title = "Initial".to_string();
    save_workspace_projection_to_path(&current, &initial).unwrap();

    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(current.with_file_name("works.lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let current_for_thread = current.clone();
    let journal_for_thread = journal.clone();
    let root_for_thread = project_root.clone();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        update_workspace_projection_with_journal_paths_at(
            &current_for_thread,
            &journal_for_thread,
            &root_for_thread,
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: Some("Concurrent update".to_string()),
                progress_summary: None,
                agent_session_id: None,
                agent_current_focus: None,
                agent_title_summary: None,
            },
            "2026-07-15T10:00:00Z".parse::<UtcTimestamp>().unwrap(),
        )
    });
    started_rx.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));

    let mut writer = WorkspaceProjection::default_for_project(&project_root);
    writer.title = "Canonical writer".to_string();
    save_workspace_projection_to_path_unlocked(&current, &writer).unwrap();
    FileExt::unlock(&lock).unwrap();
    handle.join().unwrap().unwrap();

    let projection = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(projection.title, "Canonical writer");
    assert_eq!(projection.summary.as_deref(), Some("Concurrent update"));
}

#[test]
fn atomic_projection_mutation_locks_before_read_and_preserves_a_waiting_writer() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let project_root = temp.path().join("repo");
    let mut initial = WorkspaceProjection::default_for_project(&project_root);
    initial.title = "Initial".to_string();
    save_workspace_projection_to_path(&current, &initial).unwrap();

    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(current.with_file_name("works.lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();

    let current_for_thread = current.clone();
    let root_for_thread = project_root.clone();
    let handle = std::thread::spawn(move || {
        mutate_workspace_projection_at(&current_for_thread, &root_for_thread, |projection| {
            projection.summary = Some("Atomic update".to_string());
            Ok(())
        })
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "the mutation must acquire the project lock before loading current.json"
    );

    let mut writer = WorkspaceProjection::default_for_project(&project_root);
    writer.title = "Canonical writer".to_string();
    save_workspace_projection_to_path_unlocked(&current, &writer).unwrap();
    FileExt::unlock(&lock).unwrap();
    handle.join().unwrap().unwrap();

    let projection = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(projection.title, "Canonical writer");
    assert_eq!(projection.summary.as_deref(), Some("Atomic update"));
}

#[test]
fn workspace_state_transaction_persists_assignment_and_work_event_under_one_lock() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("state/current.json");
    let works = temp.path().join("state/works.json");
    let events = temp.path().join("repo/.gwt/work/events.jsonl");
    let project_root = temp.path().join("repo");
    let now = "2026-07-15T11:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut initial = WorkspaceProjection::default_for_project(&project_root);
    initial.agents.push(WorkspaceAgentSummary {
        session_id: "session-atomic".to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(project_root.join("feature/spec-2359")),
        branch: Some("feature/spec-2359".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: now,
    });
    save_workspace_projection_to_path(&current, &initial).unwrap();

    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(works.with_extension("lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();

    let current_for_thread = current.clone();
    let works_for_thread = works.clone();
    let events_for_thread = events.clone();
    let root_for_thread = project_root.clone();
    let handle = std::thread::spawn(move || {
        transact_workspace_state_at(
            &current_for_thread,
            &works_for_thread,
            &events_for_thread,
            &root_for_thread,
            |projection, _work_items, _work_items_persisted| {
                let agent = projection
                    .agents
                    .iter_mut()
                    .find(|agent| agent.session_id == "session-atomic")
                    .unwrap();
                agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
                agent.workspace_id = Some("work-atomic".to_string());
                let mut event = WorkEvent::new(WorkEventKind::Start, "work-atomic", now);
                event.agent_session_id = Some("session-atomic".to_string());
                event.execution_container = Some(WorkspaceExecutionContainerRef {
                    branch: Some("feature/spec-2359".to_string()),
                    worktree_path: Some(root_for_thread.join("feature/spec-2359")),
                    pr_number: None,
                    pr_url: None,
                    pr_state: None,
                });
                Ok(((), vec![event]))
            },
        )
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "assignment and Work creation must wait on the same project lock"
    );

    let mut writer = initial;
    writer.summary = Some("Writer state".to_string());
    save_workspace_projection_to_path_unlocked(&current, &writer).unwrap();
    FileExt::unlock(&lock).unwrap();
    handle.join().unwrap().unwrap();

    let projection = load_workspace_projection_from_path(&current)
        .unwrap()
        .unwrap();
    assert_eq!(projection.summary.as_deref(), Some("Writer state"));
    assert_eq!(
        workspace_assignment_for_session(&projection, "session-atomic"),
        WorkspaceSessionAssignment::Assigned("work-atomic".to_string())
    );
    let work_items = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert!(work_items
        .work_items
        .iter()
        .any(|item| item.id == "work-atomic"));
}

#[test]
fn production_workspace_transaction_keeps_legacy_log_frozen_and_writes_a_shard() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    init_test_git_repo(&repo);
    let legacy = gwt_repo_local_work_events_path(&repo);
    fs::create_dir_all(legacy.parent().expect("legacy parent")).expect("legacy parent");
    let legacy_bytes = b"legacy transaction history stays frozen\n";
    fs::write(&legacy, legacy_bytes).expect("seed legacy history");
    let now = "2026-08-12T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let event_id = "transaction-shard-event";

    transact_workspace_state(&repo, |projection, _work_items, _persisted| {
        let mut event = WorkEvent::new(WorkEventKind::Start, projection.id.clone(), now);
        event.id = event_id.to_string();
        Ok(((), vec![event]))
    })
    .expect("production transaction");

    assert_eq!(fs::read(&legacy).expect("read legacy"), legacy_bytes);
    assert!(
        gwt_repo_local_work_event_shard_path(&repo, event_id).is_file(),
        "new transaction marker must publish into the shard store"
    );
}

#[test]
fn legacy_multi_branch_decomposition_waits_for_project_lock() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("repo");
    let work_items_path = temp.path().join("state/works.json");
    std::fs::create_dir_all(&project_root).unwrap();
    let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut legacy = WorkItemsProjection::empty(t0);
    for (id, branch) in [("evt-a", "work/a"), ("evt-b", "work/b")] {
        let mut event = WorkEvent::new(WorkEventKind::Update, "work-legacy-mega", t0);
        event.id = id.to_string();
        event.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some(branch.to_string()),
            worktree_path: Some(project_root.join(branch)),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        legacy.apply_event(event);
    }
    save_workspace_work_items_projection_to_path(&work_items_path, &legacy).unwrap();

    std::fs::create_dir_all(work_items_path.parent().unwrap()).unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(work_items_path.with_extension("lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let works = work_items_path.clone();
    let root = project_root.clone();
    let handle =
        std::thread::spawn(move || decompose_legacy_multi_branch_work_items_paths(&works, &root));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "decomposition must wait for the project transaction lock"
    );

    let mut writer = WorkItemsProjection::empty(t1);
    writer.apply_event(sample_work_event("work-newer-writer", t1));
    save_workspace_work_items_projection_to_path(&work_items_path, &writer).unwrap();
    FileExt::unlock(&lock).unwrap();
    assert_eq!(handle.join().unwrap().unwrap(), 0);
    let saved = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    assert!(saved
        .work_items
        .iter()
        .any(|item| item.id == "work-newer-writer"));
}

#[test]
fn resume_owner_repair_waits_for_project_lock() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().unwrap();
    let work_items_path = temp.path().join("state/works.json");
    let current_path = temp.path().join("state/current.json");
    let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    save_workspace_work_items_projection_to_path(&work_items_path, &WorkItemsProjection::empty(t0))
        .unwrap();

    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(work_items_path.with_extension("lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let works = work_items_path.clone();
    let current = current_path.clone();
    let handle = std::thread::spawn(move || repair_resume_owner_bleed_paths(&works, &current, t1));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "resume-owner repair must wait for the project transaction lock"
    );

    let mut writer = WorkItemsProjection::empty(t1);
    writer.apply_event(sample_work_event("work-repair-writer", t1));
    save_workspace_work_items_projection_to_path(&work_items_path, &writer).unwrap();
    FileExt::unlock(&lock).unwrap();
    handle.join().unwrap().unwrap();
    let saved = load_workspace_work_items_from_path(&work_items_path)
        .unwrap()
        .unwrap();
    assert!(saved
        .work_items
        .iter()
        .any(|item| item.id == "work-repair-writer"));
}

#[test]
fn resume_owner_repair_waits_for_split_current_writer_lock() {
    use fs2::FileExt;

    let temp = tempfile::tempdir().unwrap();
    let work_items_path = temp.path().join("work-state/works.json");
    let current_path = temp.path().join("current-state/current.json");
    let now = UtcTimestamp::from_unix_seconds(30_000).unwrap();
    let mut works = WorkItemsProjection::empty(now);
    for (index, branch) in ["work/a", "work/b", "work/c"].iter().enumerate() {
        let work_id = format!("work-split-repair-{index}");
        works.apply_event(bleed_backfill_event(&work_id, branch, index as i64));
        works.apply_event(bleed_resume_event(&work_id, index as i64));
    }
    save_workspace_work_items_projection_to_path(&work_items_path, &works).unwrap();

    let mut current = WorkspaceProjection::default_for_project(temp.path());
    current.title = "gwt-manage-pr".to_string();
    current.owner = Some("SPEC-2359".to_string());
    current.summary = Some("stale current state".to_string());
    save_workspace_projection_to_path(&current_path, &current).unwrap();

    let current_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(current_path.with_file_name("works.lock"))
        .unwrap();
    current_lock.lock_exclusive().unwrap();
    let works_for_thread = work_items_path.clone();
    let current_for_thread = current_path.clone();
    let handle = std::thread::spawn(move || {
        repair_resume_owner_bleed_paths(&works_for_thread, &current_for_thread, now)
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    let finished_while_current_locked = handle.is_finished();

    current.owner = Some("SPEC-newer-writer".to_string());
    current.summary = Some("newer current writer".to_string());
    save_workspace_projection_to_path_unlocked(&current_path, &current).unwrap();
    FileExt::unlock(&current_lock).unwrap();
    handle.join().unwrap().unwrap();

    assert!(
        !finished_while_current_locked,
        "resume-owner repair must wait for the split current writer lock"
    );
    let saved = load_workspace_projection_from_path(&current_path)
        .unwrap()
        .unwrap();
    assert_eq!(saved.owner.as_deref(), Some("SPEC-newer-writer"));
    assert_eq!(saved.summary.as_deref(), Some("newer current writer"));
}

#[test]
fn repo_local_event_migration_waits_for_project_lock_and_preserves_writer_file() {
    use fs2::FileExt;

    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    init_test_git_repo(&repo);
    let _home = ScopedHome::set(&home);
    let home_events = gwt_workspace_work_events_path_for_repo_path(&repo);
    let repo_events = gwt_repo_local_work_events_path(&repo);
    append_workspace_work_event_to_path(
        &home_events,
        &start_event(
            "work-legacy-event",
            "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap(),
        ),
    )
    .unwrap();

    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    std::fs::create_dir_all(work_items_path.parent().unwrap()).unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(work_items_path.with_extension("lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let thread_repo = repo.clone();
    let thread_home = home.clone();
    let handle = std::thread::spawn(move || {
        let _home = ScopedHome::set(&thread_home);
        repo_local_work_events_path_with_migration(&thread_repo)
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !handle.is_finished(),
        "first-use event migration must wait for the project transaction lock"
    );

    std::fs::create_dir_all(repo_events.parent().unwrap()).unwrap();
    std::fs::write(&repo_events, "writer-event\n").unwrap();
    FileExt::unlock(&lock).unwrap();
    assert_eq!(handle.join().unwrap().unwrap(), repo_events);
    assert_eq!(
        std::fs::read_to_string(&repo_events).unwrap(),
        "writer-event\n"
    );
}

fn init_test_git_repo(path: &Path) {
    std::fs::create_dir_all(path).expect("create repo dir");
    let output = crate::process::hidden_command("git")
        .args(["init", path.to_str().unwrap()])
        .output()
        .expect("git init");
    assert!(output.status.success(), "git init failed");
    configure_test_git_identity(path);
}

fn configure_test_git_identity(path: &Path) {
    // All callers use fresh normal repositories. Preserve Git's generated
    // core/remote configuration and avoid two child processes for fixed inputs.
    fs::OpenOptions::new()
        .append(true)
        .open(path.join(".git/config"))
        .expect("open fixture Git config")
        .write_all(b"\n[user]\n\temail = test@example.com\n\tname = Test User\n")
        .expect("seed fixture Git identity");
}

fn test_git_output(path: &Path, args: &[&str]) -> std::process::Output {
    let mut command = crate::process::hidden_command("git");
    command.args(args).current_dir(path);
    crate::process::scrub_git_env(&mut command);
    command.output().expect("run git")
}

fn run_test_git(path: &Path, args: &[&str]) {
    let output = test_git_output(path, args);
    assert!(
        output.status.success(),
        "git {args:?} failed at {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_test_workspace_home_with_linked_worktree(base: &Path) -> (PathBuf, PathBuf) {
    let workspace_home = base.join("workspace-home");
    let seed = base.join("seed");
    let bare = workspace_home.join("gwt.git");
    let worktree = workspace_home.join("work").join("issue-3412");
    std::fs::create_dir_all(&workspace_home).expect("workspace home");
    init_test_git_repo(&seed);
    run_test_git(
        &seed,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/acme/workspace-state.git",
        ],
    );
    std::fs::write(seed.join("README.md"), "workspace state\n").expect("seed README");
    run_test_git(&seed, &["add", "README.md"]);
    run_test_git(&seed, &["commit", "-m", "seed"]);
    let seed_arg = seed.to_str().expect("seed path");
    let bare_arg = bare.to_str().expect("bare path");
    run_test_git(&workspace_home, &["clone", "--bare", seed_arg, bare_arg]);
    run_test_git(
        &bare,
        &[
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/acme/workspace-state.git",
        ],
    );
    std::fs::create_dir_all(worktree.parent().expect("worktree parent")).expect("worktree parent");
    run_test_git(
        &bare,
        &[
            "worktree",
            "add",
            "-b",
            "work/issue-3412",
            worktree.to_str().expect("worktree path"),
        ],
    );
    (workspace_home, worktree)
}

/// Every WorkItems SOT currently materialized under the scoped `~/.gwt` home.
///
/// Issue #3466: a layout root and its linked worktrees used to hash to two
/// different project stores, so "the worktree must not acquire a second
/// WorkItems SOT" could be written as `!other_path.exists()`. Now that both
/// resolve to one store those paths are equal by construction, so the same
/// invariant is checked by enumerating the SOT files that actually exist.
fn materialized_work_items_sots() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(crate::paths::gwt_projects_dir()) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join("project-state").join("works.json"))
        .filter(|path| path.exists())
        .collect();
    found.sort();
    found
}

fn start_event(work_item_id: &str, at: UtcTimestamp) -> WorkEvent {
    let mut event = WorkEvent::new(WorkEventKind::Start, work_item_id, at);
    event.status_category = Some(WorkspaceStatusCategory::Active);
    event.title = Some("Repo-local work".to_string());
    event
}

fn read_work_event_shards(events_dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut shards = std::collections::BTreeMap::new();
    let mut pending = vec![events_dir.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("read {}: {error}", directory.display()),
        };
        for entry in entries {
            let entry = entry.expect("read shard entry");
            let file_type = entry.file_type().expect("shard file type");
            if file_type.is_dir() {
                pending.push(entry.path());
                continue;
            }
            let file_name = entry.file_name();
            let is_canonical_shard = file_name.to_str().is_some_and(|name| {
                let bytes = name.as_bytes();
                bytes.len() == 64 + ".jsonl".len()
                    && bytes[..64]
                        .iter()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                    && &bytes[64..] == b".jsonl"
            });
            if is_canonical_shard && file_type.is_file() {
                shards.insert(
                    file_name.to_string_lossy().into_owned(),
                    fs::read(entry.path()).expect("read shard bytes"),
                );
            }
        }
    }
    shards
}

#[test]
fn session_bound_update_validates_event_store_before_pre_persist_and_transaction_marker() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let before = fixture.state_bytes();
    let events_dir = gwt_repo_local_work_events_dir(&fixture.target.work_event_root);
    std::fs::write(&events_dir, b"not a directory").expect("invalid event store");
    let pre_persist_called = std::sync::atomic::AtomicBool::new(false);

    let result = update_workspace_projection_with_journal_for_resolved_work_target(
        &fixture.target,
        WorkspaceProjectionUpdate {
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("must fail before reservation".to_string()),
            progress_summary: None,
            agent_session_id: Some(T812_SESSION_ID.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
        TrackedWorkEventPolicy::Persist,
        |_, _| Ok(()),
        |_, _| {
            pre_persist_called.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
    );

    assert!(result.is_err(), "invalid store must fail closed");
    assert!(
        !pre_persist_called.load(std::sync::atomic::Ordering::SeqCst),
        "write-ahead reservation must not run for an invalid tracked store"
    );
    assert_eq!(fixture.state_bytes(), before);
    for marker in [
        pending_workspace_state_transaction_path(&fixture.current_path),
        pending_workspace_state_transaction_path_for_work_items(&fixture.work_items_path),
    ] {
        assert!(
            !marker.exists(),
            "invalid event store must be rejected before marker {}",
            marker.display()
        );
    }
}

#[test]
fn work_event_shards_preserve_legacy_path_bound_audit_identity() {
    let root = tempfile::tempdir().unwrap();
    let parent = "legacy-audit-parent";
    let id = successor_work_id(parent);
    let mut audit = WorkEvent::new(
        WorkEventKind::Discard,
        &id,
        "2026-10-23T00:00:00Z".parse::<UtcTimestamp>().unwrap(),
    );
    audit.id = format!("superseded-{id}");
    audit.related_work_item_id = Some(parent.into());
    audit.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/issue-6127".into()),
        worktree_path: Some(root.path().to_path_buf()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    audit.bind_successor_supersession_identity().unwrap();
    let events_dir = gwt_repo_local_work_events_dir(root.path());
    write_workspace_work_event_shards_to_dir(&events_dir, std::slice::from_ref(&audit)).unwrap();
    let path = gwt_work_event_shard_path(&events_dir, &audit.id);
    let reloaded: WorkEvent = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(reloaded.is_successor_supersession());
    assert_eq!(reloaded, audit, "legacy payloads remain path-bound");
    let mut tampered = reloaded;
    tampered.execution_container.as_mut().unwrap().worktree_path = Some(PathBuf::from("."));
    assert!(!tampered.is_successor_supersession());
}

#[test]
fn work_event_shards_resolve_portable_containers_and_preserve_legacy_absolute_paths() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let (_, project_root) = init_test_workspace_home_with_linked_worktree(workspace.path());
    let now = "2026-10-22T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut portable = start_event("work-portable-container", now);
    portable.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/issue-3412".to_string()),
        worktree_path: Some(project_root.clone()),
        pr_number: Some(3744),
        pr_url: None,
        pr_state: None,
    });
    let events_dir = gwt_repo_local_work_events_dir(&project_root);
    write_workspace_work_event_shards_to_dir(&events_dir, std::slice::from_ref(&portable))
        .expect("write portable shard");
    let portable_bytes = fs::read(gwt_work_event_shard_path(&events_dir, &portable.id))
        .expect("read portable source");
    let wire: serde_json::Value = serde_json::from_slice(&portable_bytes).expect("wire event");
    assert_eq!(
        wire["execution_container"]["worktree_path"], ".",
        "tracked shards must identify their owning root without a host path"
    );

    let mut legacy = portable.clone();
    legacy.id = "legacy-absolute-container".to_string();
    legacy.work_item_id = "work-legacy-container".to_string();
    legacy.execution_container.as_mut().unwrap().worktree_path =
        Some(PathBuf::from("/other-host/repository/work/issue-3412"));
    let legacy_path = gwt_work_event_shard_path(&events_dir, &legacy.id);
    fs::create_dir_all(legacy_path.parent().unwrap()).expect("legacy bucket");
    let mut legacy_bytes = serde_json::to_vec(&legacy).expect("legacy source");
    legacy_bytes.push(b'\n');
    fs::write(&legacy_path, &legacy_bytes).expect("write legacy source");
    write_workspace_work_event_shards_to_dir(&events_dir, std::slice::from_ref(&legacy))
        .expect("replaying an existing absolute shard must remain idempotent");
    assert!(workspace_work_event_shard_matches(&project_root, &portable).unwrap());
    assert!(workspace_work_event_shard_matches(&project_root, &legacy).unwrap());

    let mut copied = portable.clone();
    copied.id = "portable-copy-from-another-branch".into();
    copied.work_item_id = "work-copied-container".into();
    copied.execution_container.as_mut().unwrap().branch = Some("work/another-branch".into());
    write_workspace_work_event_shards_to_dir(&events_dir, &[copied]).unwrap();

    assert_eq!(
        rebuild_work_items_from_events_for_repo(&project_root).expect("rebuild portable history"),
        WorkItemsRebuildOutcome::Applied
    );
    let rebuilt = load_workspace_work_items(&project_root)
        .expect("load projection")
        .expect("rebuilt projection");
    let expected_root = dunce::canonicalize(&project_root).expect("canonical root");
    for (work_id, expected_path) in [
        ("work-portable-container", expected_root.as_path()),
        (
            "work-legacy-container",
            legacy
                .execution_container
                .as_ref()
                .unwrap()
                .worktree_path
                .as_deref()
                .unwrap(),
        ),
    ] {
        let container = &rebuilt
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("rebuilt Work")
            .execution_containers[0];
        assert_eq!(container.worktree_path.as_deref(), Some(expected_path));
        assert_eq!(container.pr_number, Some(3744));
    }
    assert!(
        rebuilt
            .work_items
            .iter()
            .find(|item| item.id == "work-copied-container")
            .unwrap()
            .execution_containers[0]
            .worktree_path
            .is_none(),
        "manual rebuild must not assign a copied branch's event to the reader's root"
    );
    assert_eq!(fs::read(legacy_path).unwrap(), legacy_bytes);
    assert_eq!(
        fs::read(gwt_work_event_shard_path(&events_dir, &portable.id)).unwrap(),
        portable_bytes,
        "resolution must never rewrite immutable sources"
    );
}

#[test]
fn work_event_shards_refuse_foreign_and_traversing_paths_before_batch_publication() {
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    let foreign = workspace.path().join("foreign-worktree");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&foreign).unwrap();
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    let now = "2026-10-22T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut valid = start_event("work-valid-container", now);
    valid.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/target".into()),
        worktree_path: Some(repo),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    for path in [foreign, PathBuf::from("../escape")] {
        let mut invalid = valid.clone();
        invalid.id = "event-foreign-container".into();
        invalid.execution_container.as_mut().unwrap().worktree_path = Some(path);
        write_workspace_work_event_shards_to_dir(&events_dir, &[valid.clone(), invalid.clone()])
            .expect_err("a foreign or traversing path must refuse the entire batch");
        for event in [&valid, &invalid] {
            assert!(!gwt_work_event_shard_path(&events_dir, &event.id).exists());
        }
    }
}

#[test]
fn production_work_event_writer_creates_one_immutable_shard() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let legacy = gwt_repo_local_work_events_path(&repo);
    std::fs::create_dir_all(legacy.parent().expect("legacy parent")).expect("create work dir");
    let legacy_bytes = b"legacy history must stay frozen\n";
    std::fs::write(&legacy, legacy_bytes).expect("seed legacy monolith");

    let now = "2026-08-12T09:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut event = start_event("work-sharded", now);
    event.id = "../../legacy:event?ID".to_string();
    record_workspace_work_event(&repo, event.clone()).expect("record shard");

    let shard = gwt_repo_local_work_event_shard_path(&repo, &event.id);
    let digest = shard
        .file_stem()
        .and_then(|name| name.to_str())
        .expect("digest filename");
    assert_eq!(
        shard
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str()),
        Some(&digest[..2]),
        "new writes must use the deterministic first-byte bucket"
    );
    assert_eq!(
        shard.parent().and_then(Path::parent),
        Some(gwt_repo_local_work_events_dir(&repo).as_path())
    );
    let expected = serde_json::to_string(&event).expect("canonical event") + "\n";
    assert_eq!(
        std::fs::read(&shard).expect("read shard"),
        expected.as_bytes()
    );
    assert_eq!(std::fs::read(&legacy).expect("read legacy"), legacy_bytes);
    assert_eq!(
        std::fs::read_dir(gwt_repo_local_work_events_dir(&repo))
            .expect("read shard store")
            .count(),
        1,
        "one event owns one deterministic bucket"
    );
    assert_eq!(
        std::fs::read_dir(shard.parent().expect("bucket"))
            .expect("read bucket")
            .count(),
        1,
        "one event owns one newline-terminated shard"
    );

    let before = std::fs::read(&shard).expect("read before replay");
    record_workspace_work_event(&repo, event).expect("byte-identical replay is idempotent");
    assert_eq!(std::fs::read(&shard).expect("read after replay"), before);
    assert_eq!(
        std::fs::read(&legacy).expect("read legacy again"),
        legacy_bytes
    );
}

#[test]
fn manual_rebuild_reads_legacy_flat_and_canonical_bucketed_shards() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    std::fs::create_dir_all(&events_dir).expect("event store");

    let now = "2026-08-13T02:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut flat = start_event("work-flat-compatible", now);
    flat.id = "event-flat-compatible".to_string();
    let canonical_flat_name = gwt_work_event_shard_path(&events_dir, &flat.id)
        .file_name()
        .expect("flat shard name")
        .to_owned();
    let flat_path = events_dir.join(canonical_flat_name);
    let mut flat_bytes = serde_json::to_vec(&flat).expect("serialize flat event");
    flat_bytes.push(b'\n');
    std::fs::write(&flat_path, flat_bytes).expect("seed W-33 flat shard");

    let mut bucketed = start_event("work-bucketed-compatible", now + time::Duration::seconds(1));
    bucketed.id = "event-bucketed-compatible".to_string();
    write_workspace_work_event_shards_to_dir(&events_dir, std::slice::from_ref(&bucketed))
        .expect("write canonical bucketed shard");
    let bucketed_path = gwt_work_event_shard_path(&events_dir, &bucketed.id);
    assert_eq!(
        bucketed_path.parent().and_then(Path::parent),
        Some(events_dir.as_path()),
        "canonical writer must not create another flat shard"
    );

    assert_eq!(
        rebuild_work_items_from_events_for_repo(&repo).expect("dual-layout rebuild"),
        WorkItemsRebuildOutcome::Applied
    );
    let projection =
        load_workspace_work_items_from_path(&gwt_workspace_work_items_path_for_repo_path(&repo))
            .expect("load WorkItems")
            .expect("rebuilt WorkItems");
    for work_id in ["work-flat-compatible", "work-bucketed-compatible"] {
        assert!(
            projection.work_items.iter().any(|item| item.id == work_id),
            "missing compatible source {work_id}"
        );
    }
}

#[test]
fn manual_rebuild_rejects_valid_shard_in_the_wrong_bucket_without_mutation() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let now = "2026-08-13T02:10:00Z".parse::<UtcTimestamp>().unwrap();
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let mut preserved = WorkItemsProjection::empty(now);
    preserved.apply_event(start_event("work-preserved-wrong-bucket", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &preserved)
        .expect("seed projection");
    let projection_before = std::fs::read(&work_items_path).expect("projection bytes");
    let marker = work_items_path
        .parent()
        .expect("project state")
        .join("work_items.migration.json");
    let marker_before = b"{\"version\":0,\"preserve\":true}\n";
    std::fs::write(&marker, marker_before).expect("seed marker");

    let mut misplaced = start_event("work-wrong-bucket", now);
    misplaced.id = "event-wrong-bucket".to_string();
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    let canonical = gwt_work_event_shard_path(&events_dir, &misplaced.id);
    let canonical_bucket = canonical
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .expect("canonical bucket");
    let wrong_bucket = if canonical_bucket == "00" { "ff" } else { "00" };
    let misplaced_path = events_dir
        .join(wrong_bucket)
        .join(canonical.file_name().expect("shard filename"));
    std::fs::create_dir_all(misplaced_path.parent().expect("wrong bucket"))
        .expect("create wrong bucket");
    let mut bytes = serde_json::to_vec(&misplaced).expect("serialize misplaced event");
    bytes.push(b'\n');
    std::fs::write(&misplaced_path, bytes).expect("write misplaced shard");

    let error = rebuild_work_items_from_events_for_repo(&repo)
        .expect_err("wrong-bucket shard must fail closed");
    assert!(error.to_string().contains("bucket"), "{error}");
    assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
    assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
}

#[test]
fn production_work_event_writer_rejects_divergent_same_id_without_mutation() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let now = "2026-08-12T09:01:00Z".parse::<UtcTimestamp>().unwrap();
    let mut original = start_event("work-divergent", now);
    original.id = "compatible/non-uuid/id".to_string();
    record_workspace_work_event(&repo, original.clone()).expect("record original");
    let shard = gwt_repo_local_work_event_shard_path(&repo, &original.id);
    let before = std::fs::read(&shard).expect("read original shard");

    let mut divergent = original;
    divergent.title = Some("different payload".to_string());
    let error = record_workspace_work_event(&repo, divergent)
        .expect_err("same event identity with different bytes must fail closed");

    assert!(error.to_string().contains("divergent Work event shard"));
    assert_eq!(std::fs::read(&shard).expect("read refused shard"), before);
}

#[test]
fn production_work_event_writer_rejects_mismatched_existing_shard() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let now = "2026-08-12T09:02:00Z".parse::<UtcTimestamp>().unwrap();
    let mut requested = start_event("work-requested", now);
    requested.id = "requested-event".to_string();
    let mut wrong = start_event("work-wrong", now);
    wrong.id = "other-event".to_string();
    let shard = gwt_repo_local_work_event_shard_path(&repo, &requested.id);
    std::fs::create_dir_all(shard.parent().expect("shard parent")).expect("create shard store");
    let wrong_bytes = serde_json::to_string(&wrong).expect("wrong event") + "\n";
    std::fs::write(&shard, &wrong_bytes).expect("seed mismatched shard");

    let error = record_workspace_work_event(&repo, requested)
        .expect_err("filename/payload identity mismatch must fail closed");

    assert!(error.to_string().contains("divergent Work event shard"));
    assert_eq!(
        std::fs::read(&shard).expect("read mismatch"),
        wrong_bytes.as_bytes()
    );
}

#[test]
fn event_shard_batch_rejects_divergent_duplicate_id_before_filesystem_mutation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    let now = "2026-08-12T11:05:00Z".parse::<UtcTimestamp>().unwrap();
    let mut first = start_event("work-batch", now);
    first.id = "duplicate-batch-event".to_string();
    let mut divergent = first.clone();
    divergent.summary = Some("different canonical bytes".to_string());

    let error = write_workspace_work_event_shards_to_dir(&events_dir, &[first, divergent])
        .expect_err("divergent duplicate identity must fail before publication");

    assert!(error.to_string().contains("divergent Work event shard"));
    assert!(
        !events_dir.exists(),
        "batch validation must not create a directory, temp, or shard"
    );
}

#[test]
fn event_shard_batch_deduplicates_identical_id_and_ignores_temp_residue() {
    let temp = tempfile::tempdir().expect("tempdir");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    let now = "2026-08-12T11:06:00Z".parse::<UtcTimestamp>().unwrap();
    let mut event = start_event("work-batch-identical", now);
    event.id = "identical-batch-event".to_string();

    write_workspace_work_event_shards_to_dir(&events_dir, &[event.clone(), event.clone()])
        .expect("identical duplicate batch is idempotent");
    fs::write(
        events_dir.join(".active.jsonl.create-123-concurrent"),
        b"writer-owned temporary bytes",
    )
    .expect("seed active concurrent temp");

    let shards = read_work_event_shards(&events_dir);
    assert_eq!(shards.len(), 1, "only canonical shard names are enumerable");
    assert!(shards.contains_key(
        gwt_repo_local_work_event_shard_path(temp.path().join("repo").as_path(), &event.id)
            .file_name()
            .expect("shard name")
            .to_string_lossy()
            .as_ref()
    ));
    assert!(
        events_dir
            .join(".active.jsonl.create-123-concurrent")
            .is_file(),
        "enumeration must never clean another writer's active temp"
    );
}

#[test]
fn production_work_event_shards_merge_cleanly_with_the_default_git_driver() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().expect("git fixture");
    let base = temp.path().join("base");
    let left = temp.path().join("left");
    let right = temp.path().join("right");
    init_test_git_repo(&base);
    std::fs::write(base.join("source.txt"), "base\n").expect("seed source");
    run_test_git(&base, &["add", "source.txt"]);
    run_test_git(&base, &["commit", "-m", "base"]);
    run_test_git(
        temp.path(),
        &[
            "clone",
            base.to_str().expect("base path"),
            left.to_str().expect("left path"),
        ],
    );
    run_test_git(
        temp.path(),
        &[
            "clone",
            base.to_str().expect("base path"),
            right.to_str().expect("right path"),
        ],
    );
    configure_test_git_identity(&left);
    configure_test_git_identity(&right);

    let now = "2026-08-12T09:03:00Z".parse::<UtcTimestamp>().unwrap();
    let mut left_event = start_event("work-left", now);
    left_event.id = "event-left".to_string();
    record_workspace_work_event(&left, left_event.clone()).expect("record left event");
    run_test_git(&left, &["add", ".gwt/work/events"]);
    run_test_git(&left, &["commit", "-m", "left event"]);

    let mut right_event = start_event("work-right", now + time::Duration::seconds(1));
    right_event.id = "event-right".to_string();
    record_workspace_work_event(&right, right_event.clone()).expect("record right event");
    run_test_git(&right, &["add", ".gwt/work/events"]);
    run_test_git(&right, &["commit", "-m", "right event"]);

    run_test_git(
        &left,
        &[
            "fetch",
            right.to_str().expect("right path"),
            "HEAD:refs/remotes/test/right",
        ],
    );
    let merge = test_git_output(
        &left,
        &[
            "merge-tree",
            "--write-tree",
            "HEAD",
            "refs/remotes/test/right",
        ],
    );
    assert!(
        merge.status.success(),
        "independent event shards must merge without attributes: {}",
        String::from_utf8_lossy(&merge.stderr)
    );
    let tree = String::from_utf8_lossy(&merge.stdout)
        .lines()
        .next()
        .expect("merge tree id")
        .to_string();
    let listing = test_git_output(&left, &["ls-tree", "-r", &tree, ".gwt/work/events"]);
    assert!(listing.status.success(), "list merged shards");
    let listing = String::from_utf8_lossy(&listing.stdout);
    for event in [&left_event, &right_event] {
        let path = gwt_repo_local_work_event_shard_path(&left, &event.id);
        let name = path.file_name().expect("shard name").to_string_lossy();
        assert!(
            listing.contains(name.as_ref()),
            "merged tree must retain {name}"
        );
    }
}

#[test]
fn default_git_driver_keeps_an_ordinary_source_conflict_visible() {
    let temp = tempfile::tempdir().expect("git fixture");
    let base = temp.path().join("base");
    let left = temp.path().join("left");
    let right = temp.path().join("right");
    init_test_git_repo(&base);
    std::fs::write(base.join("source.txt"), "base\n").expect("seed source");
    run_test_git(&base, &["add", "source.txt"]);
    run_test_git(&base, &["commit", "-m", "base"]);
    run_test_git(
        temp.path(),
        &[
            "clone",
            base.to_str().expect("base path"),
            left.to_str().expect("left path"),
        ],
    );
    run_test_git(
        temp.path(),
        &[
            "clone",
            base.to_str().expect("base path"),
            right.to_str().expect("right path"),
        ],
    );
    configure_test_git_identity(&left);
    configure_test_git_identity(&right);
    std::fs::write(left.join("source.txt"), "left\n").expect("left source");
    run_test_git(&left, &["commit", "-am", "left source"]);
    std::fs::write(right.join("source.txt"), "right\n").expect("right source");
    run_test_git(&right, &["commit", "-am", "right source"]);
    run_test_git(
        &left,
        &[
            "fetch",
            right.to_str().expect("right path"),
            "HEAD:refs/remotes/test/right",
        ],
    );

    let merge = test_git_output(
        &left,
        &[
            "merge-tree",
            "--write-tree",
            "HEAD",
            "refs/remotes/test/right",
        ],
    );
    assert!(
        !merge.status.success(),
        "ordinary same-path source edits must remain a real conflict"
    );
}

#[test]
fn record_workspace_work_event_writes_to_repo_local_event_shard() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let t1 = "2026-06-05T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let event = start_event("wi-repo-local", t1);
    record_workspace_work_event(&repo, event.clone()).expect("record event");

    let shard = gwt_repo_local_work_event_shard_path(&repo, &event.id);
    let body = std::fs::read_to_string(&shard).expect("read event shard");
    assert!(body.contains("wi-repo-local"), "event payload present");
    assert!(body.ends_with('\n'), "event shard must end with newline");
    assert!(
        !gwt_repo_local_work_events_path(&repo).exists(),
        "legacy repo-local monolith must not be created by the new writer"
    );

    // The home Project State event log must NOT be written for new events.
    let home_events = gwt_workspace_work_events_path_for_repo_path(&repo);
    assert!(
        !home_events.exists(),
        "home project-state event log must not receive new events"
    );
}

#[test]
fn record_workspace_work_event_does_not_add_a_shard_merge_attribute() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);
    // Shards merge with Git's default driver, so the writer must not mutate
    // repository attributes or bind the directory to a custom merge driver.
    std::fs::write(repo.join(".gitattributes"), "*.sh text eol=lf\n").expect("seed gitattributes");

    let t1 = "2026-06-05T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    record_workspace_work_event(&repo, start_event("wi-attr", t1)).expect("record 1");
    record_workspace_work_event(
        &repo,
        start_event("wi-attr-2", t1 + time::Duration::seconds(1)),
    )
    .expect("record 2");

    let attributes =
        std::fs::read_to_string(repo.join(".gitattributes")).expect("read gitattributes");
    assert_eq!(attributes, "*.sh text eol=lf\n");
}

#[test]
fn production_writer_migrates_legacy_history_once_without_appending_new_events() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    // Seed the home Project State event log as a legacy compatibility source.
    let home_events = gwt_workspace_work_events_path_for_repo_path(&repo);
    let t0 = "2026-06-01T09:00:00Z".parse::<UtcTimestamp>().unwrap();
    append_workspace_work_event_to_path(&home_events, &start_event("wi-historical", t0))
        .expect("seed home events");

    let repo_local = repo.join(".gwt").join("work").join("events.jsonl");
    assert!(!repo_local.exists(), "precondition: repo-local absent");

    let t1 = "2026-06-05T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let new_event = start_event("wi-new", t1);
    record_workspace_work_event(&repo, new_event.clone()).expect("record new");
    let migrated_before = std::fs::read(&repo_local).expect("read migrated legacy history");
    assert!(String::from_utf8_lossy(&migrated_before).contains("wi-historical"));
    assert!(!String::from_utf8_lossy(&migrated_before).contains("wi-new"));
    assert!(gwt_repo_local_work_event_shard_path(&repo, &new_event.id).is_file());

    // Even subsequent production records leave the legacy source unchanged.
    append_workspace_work_event_to_path(
        &home_events,
        &start_event("wi-home-after-migration", t1 + time::Duration::seconds(5)),
    )
    .expect("append post-migration home event");

    let second = start_event("wi-second", t1 + time::Duration::seconds(10));
    record_workspace_work_event(&repo, second.clone()).expect("record second");
    assert!(
        gwt_repo_local_work_event_shard_path(&repo, &second.id).is_file(),
        "second event uses its own shard"
    );
    assert_eq!(
        std::fs::read(&repo_local).expect("read frozen migrated history"),
        migrated_before,
        "new production events never append the migrated monolith"
    );
    let home_body = std::fs::read_to_string(&home_events).expect("read legacy home log");
    assert!(home_body.contains("wi-historical"));
    assert!(home_body.contains("wi-home-after-migration"));
    assert!(!home_body.contains("wi-new"));
    assert!(!home_body.contains("wi-second"));
}

#[cfg(unix)]
#[test]
fn production_writer_validates_managed_store_path_before_legacy_migration() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let now = "2026-08-12T03:30:00Z".parse::<UtcTimestamp>().unwrap();

    for managed_component in [".gwt", ".gwt/work", ".gwt/work/events"] {
        let case = managed_component.replace('/', "-");
        let repo = workspace.path().join(format!("repo-{case}"));
        init_test_git_repo(&repo);

        let home_events = gwt_workspace_work_events_path_for_repo_path(&repo);
        append_workspace_work_event_to_path(
            &home_events,
            &start_event(&format!("work-home-{case}"), now),
        )
        .expect("seed home legacy event");
        let home_before = std::fs::read(&home_events).expect("home legacy bytes");
        let repo_legacy = gwt_repo_local_work_events_path(&repo);
        assert!(!repo_legacy.exists(), "repo legacy starts absent");

        let external = workspace.path().join(format!("external-{case}"));
        std::fs::create_dir_all(&external).expect("external target");
        let link = repo.join(managed_component);
        std::fs::create_dir_all(link.parent().expect("managed parent"))
            .expect("managed parent directory");
        std::os::unix::fs::symlink(&external, &link).expect("managed component symlink");

        record_workspace_work_event(
            &repo,
            start_event(
                &format!("work-new-{case}"),
                now + time::Duration::seconds(1),
            ),
        )
        .expect_err("production writer must reject a symlinked managed store path");

        assert_eq!(
            std::fs::read(&home_events).expect("home legacy remains"),
            home_before,
            "home legacy bytes must remain unchanged for {managed_component}"
        );
        assert!(
            !repo_legacy.exists(),
            "repo legacy must not be migrated through {managed_component}"
        );
        assert_eq!(
            std::fs::read_dir(&external).unwrap().count(),
            0,
            "no path may be created outside the repository through {managed_component}"
        );
    }
}

#[test]
fn rebuild_work_items_uses_repo_local_events_after_migration() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    // A Done then later Update in the home log; rebuild must replay through
    // the repo-local log and recover the terminal Done state (regression
    // coverage that the repo-local path drives the existing rebuild).
    let home_events = gwt_workspace_work_events_path_for_repo_path(&repo);
    let t1 = "2026-06-01T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t2 = "2026-06-01T11:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut done = WorkEvent::new(WorkEventKind::Done, "wi-rebuild", t1);
    done.status_category = Some(WorkspaceStatusCategory::Done);
    append_workspace_work_event_to_path(&home_events, &done).expect("seed done");
    let update = WorkEvent::new(WorkEventKind::Update, "wi-rebuild", t2);
    append_workspace_work_event_to_path(&home_events, &update).expect("seed update");

    let outcome = rebuild_work_items_from_events_for_repo(&repo).expect("rebuild");
    assert_eq!(outcome, WorkItemsRebuildOutcome::Applied);

    // The rebuild must have migrated and replayed the repo-local log.
    let repo_local = repo.join(".gwt").join("work").join("events.jsonl");
    assert!(
        repo_local.is_file(),
        "rebuild migrates events into repo-local log"
    );

    let projection =
        load_workspace_work_items_from_path(&gwt_workspace_work_items_path_for_repo_path(&repo))
            .expect("load")
            .expect("present");
    let item = projection
        .work_items
        .iter()
        .find(|it| it.id == "wi-rebuild")
        .expect("rebuilt item");
    assert_eq!(
        item.status_category,
        WorkspaceStatusCategory::Done,
        "Done terminal state recovered via repo-local replay"
    );
}

#[test]
fn manual_rebuild_replays_shards_after_the_legacy_v1_marker() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let now = "2026-08-13T03:00:00Z".parse::<UtcTimestamp>().unwrap();
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let mut legacy_projection = WorkItemsProjection::empty(now);
    legacy_projection.apply_event(start_event("work-before-shards", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &legacy_projection)
        .expect("seed legacy projection");
    let marker = work_items_path
        .parent()
        .expect("project state")
        .join("work_items.migration.json");
    std::fs::write(&marker, b"{\"version\":1}\n").expect("seed legacy v1 marker");

    let mut shard_event = start_event(
        "work-recovered-from-shard",
        now + time::Duration::seconds(1),
    );
    shard_event.id = "event-after-legacy-rebuild-marker".to_string();
    write_workspace_work_event_shards_to_dir(
        &gwt_repo_local_work_events_dir(&repo),
        std::slice::from_ref(&shard_event),
    )
    .expect("seed shard added after v1 rebuild");

    assert_eq!(
        rebuild_work_items_from_events_for_repo(&repo).expect("rebuild shard generation"),
        WorkItemsRebuildOutcome::Applied,
        "the legacy-only v1 marker must not suppress shard recovery"
    );
    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load WorkItems")
        .expect("WorkItems exist");
    assert!(projection
        .work_items
        .iter()
        .any(|item| item.id == "work-recovered-from-shard"));
}

#[test]
fn manual_rebuild_empty_shard_store_preserves_projection_and_marker_as_missing() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let now = "2026-08-13T03:10:00Z".parse::<UtcTimestamp>().unwrap();
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let mut preserved = WorkItemsProjection::empty(now);
    preserved.apply_event(start_event("work-preserved-empty-store", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &preserved)
        .expect("seed projection");
    let projection_before = std::fs::read(&work_items_path).expect("projection bytes");
    let marker = work_items_path
        .parent()
        .expect("project state")
        .join("work_items.migration.json");
    let marker_before = b"{\"version\":0,\"preserve\":true}\n";
    std::fs::write(&marker, marker_before).expect("seed stale marker");
    std::fs::create_dir_all(gwt_repo_local_work_events_dir(&repo)).expect("empty shard store");

    assert_eq!(
        rebuild_work_items_from_events_for_repo(&repo).expect("empty source"),
        WorkItemsRebuildOutcome::Missing
    );
    assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
    assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
}

#[test]
fn manual_rebuild_missing_event_store_preserves_existing_projection() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let now = "2026-08-13T03:20:00Z".parse::<UtcTimestamp>().unwrap();
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let mut preserved = WorkItemsProjection::empty(now);
    preserved.apply_event(start_event("work-preserved-missing-store", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &preserved)
        .expect("seed projection");
    let projection_before = std::fs::read(&work_items_path).expect("projection bytes");

    assert_eq!(
        rebuild_work_items_from_events_for_repo(&repo).expect("missing source"),
        WorkItemsRebuildOutcome::Missing
    );
    assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
    assert!(!gwt_repo_local_work_events_dir(&repo).exists());
}

#[test]
fn manual_rebuild_dual_reads_legacy_and_shards_in_global_order_exactly_once() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let earlier_at = "2026-08-12T01:00:00Z".parse::<UtcTimestamp>().unwrap();
    let later_at = "2026-08-12T02:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut earlier = WorkEvent::new(WorkEventKind::Start, "work-manual-dual", earlier_at);
    earlier.id = "evt-manual-earlier".to_string();
    earlier.title = Some("Earlier shard title".to_string());
    earlier.status_category = Some(WorkspaceStatusCategory::Active);
    let mut later = WorkEvent::new(WorkEventKind::Update, "work-manual-dual", later_at);
    later.id = "evt-manual-later".to_string();
    later.title = Some("Later legacy title".to_string());
    later.status_category = Some(WorkspaceStatusCategory::Active);

    let legacy = gwt_repo_local_work_events_path(&repo);
    append_workspace_work_event_to_path(&legacy, &later).expect("later legacy event");
    write_workspace_work_event_shards_to_dir(
        &gwt_repo_local_work_events_dir(&repo),
        &[earlier.clone(), later.clone()],
    )
    .expect("canonical shards including duplicate legacy identity");

    let opaque_id = "evt-manual-future";
    let opaque_shard = gwt_work_event_shard_path(&gwt_repo_local_work_events_dir(&repo), opaque_id);
    let opaque_bytes = format!(
        "{{\"id\":\"{opaque_id}\",\"work_item_id\":\"work-manual-future\",\"kind\":\"future_kind\",\"updated_at\":\"2026-08-12T03:00:00Z\",\"future_field\":{{\"preserve\":true}}}}\n"
    )
    .into_bytes();
    std::fs::create_dir_all(opaque_shard.parent().expect("opaque bucket")).expect("opaque bucket");
    std::fs::write(&opaque_shard, &opaque_bytes).expect("opaque future shard");

    let outcome = rebuild_work_items_from_events_for_repo(&repo).expect("manual dual rebuild");

    assert_eq!(outcome, WorkItemsRebuildOutcome::Applied);
    let projection =
        load_workspace_work_items_from_path(&gwt_workspace_work_items_path_for_repo_path(&repo))
            .expect("load")
            .expect("projection");
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-manual-dual")
        .expect("dual-read Work");
    assert_eq!(item.title, "Later legacy title", "global timestamp order");
    assert_eq!(
        item.events.len(),
        2,
        "duplicate event id folds exactly once"
    );
    assert!(!projection
        .work_items
        .iter()
        .any(|item| item.id == "work-manual-future"));
    assert_eq!(
        std::fs::read(&opaque_shard).expect("opaque shard bytes"),
        opaque_bytes,
        "future opaque source remains byte-identical"
    );
}

#[test]
fn manual_rebuild_invalid_shard_preserves_existing_projection_and_marker() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let now = "2026-08-12T04:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(now);
    projection.apply_event(start_event("work-preserved-manual", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed projection");
    let projection_before = std::fs::read(&work_items_path).expect("projection bytes");
    let marker = work_items_path
        .parent()
        .unwrap()
        .join("work_items.migration.json");
    let marker_before = b"{\"version\":0,\"preserve\":true}\n";
    std::fs::write(&marker, marker_before).expect("stale marker");

    let invalid_id = "evt-manual-id-only";
    let invalid_shard =
        gwt_work_event_shard_path(&gwt_repo_local_work_events_dir(&repo), invalid_id);
    std::fs::create_dir_all(invalid_shard.parent().unwrap()).expect("event store");
    std::fs::write(&invalid_shard, format!("{{\"id\":\"{invalid_id}\"}}\n"))
        .expect("invalid shard");

    rebuild_work_items_from_events_for_repo(&repo)
        .expect_err("invalid canonical shard must fail closed");

    assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
    assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
}

enum ColdInvalidShard {
    Malformed,
    HashMismatch,
    #[cfg(unix)]
    Symlink,
}

fn assert_cold_manual_rebuild_invalid_shard_is_zero_mutation(kind: ColdInvalidShard) {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let now = "2026-08-12T04:10:00Z".parse::<UtcTimestamp>().unwrap();
    let legacy_work_items = legacy_workspace_work_items_path_for_repo_path(&repo);
    let mut legacy_projection = WorkItemsProjection::empty(now);
    legacy_projection.apply_event(start_event("work-legacy-projection", now));
    std::fs::create_dir_all(legacy_work_items.parent().unwrap()).unwrap();
    std::fs::write(
        &legacy_work_items,
        serde_json::to_vec(&legacy_projection).unwrap(),
    )
    .unwrap();
    let legacy_work_items_before =
        std::fs::read(&legacy_work_items).expect("legacy WorkItems bytes");

    let home_events = gwt_workspace_work_events_path_for_repo_path(&repo);
    append_workspace_work_event_to_path(
        &home_events,
        &start_event("work-home-legacy", now + time::Duration::seconds(1)),
    )
    .expect("seed home legacy events");
    let home_events_before = std::fs::read(&home_events).expect("home legacy event bytes");

    let events_dir = gwt_repo_local_work_events_dir(&repo);
    std::fs::create_dir_all(&events_dir).expect("canonical event store");
    let (invalid_shard, invalid_bytes) = match kind {
        ColdInvalidShard::Malformed => {
            let event_id = "evt-cold-malformed";
            let shard = gwt_work_event_shard_path(&events_dir, event_id);
            std::fs::create_dir_all(shard.parent().expect("malformed bucket"))
                .expect("malformed bucket");
            std::fs::write(&shard, format!("{{\"id\":\"{event_id}\"}}\n"))
                .expect("malformed shard");
            let bytes = std::fs::read(&shard).expect("malformed bytes");
            (shard, bytes)
        }
        ColdInvalidShard::HashMismatch => {
            let mut event = start_event("work-hash-mismatch", now);
            event.id = "evt-cold-hash-body".to_string();
            let shard = gwt_work_event_shard_path(&events_dir, "evt-cold-hash-path");
            std::fs::create_dir_all(shard.parent().expect("mismatch bucket"))
                .expect("mismatch bucket");
            let mut bytes = serde_json::to_vec(&event).expect("serialize mismatched event");
            bytes.push(b'\n');
            std::fs::write(&shard, &bytes).expect("hash-mismatched shard");
            (shard, bytes)
        }
        #[cfg(unix)]
        ColdInvalidShard::Symlink => {
            let mut event = start_event("work-symlink-source", now);
            event.id = "evt-cold-symlink".to_string();
            let mut bytes = serde_json::to_vec(&event).expect("serialize symlink event");
            bytes.push(b'\n');
            let external = workspace.path().join("external-shard.jsonl");
            std::fs::write(&external, &bytes).expect("external shard target");
            let shard = gwt_work_event_shard_path(&events_dir, &event.id);
            std::fs::create_dir_all(shard.parent().expect("symlink bucket"))
                .expect("symlink bucket");
            std::os::unix::fs::symlink(&external, &shard).expect("symlink shard");
            (shard, bytes)
        }
    };

    let canonical_work_items = gwt_workspace_work_items_path_for_repo_path(&repo);
    let marker = canonical_work_items
        .parent()
        .expect("project-state directory")
        .join("work_items.migration.json");
    let repo_legacy = gwt_repo_local_work_events_path(&repo);
    let attributes = repo.join(".gitattributes");
    assert!(!canonical_work_items.exists(), "cold canonical WorkItems");
    assert!(!marker.exists(), "cold rebuild marker");
    assert!(!repo_legacy.exists(), "cold repo legacy log");
    assert!(!attributes.exists(), "cold gitattributes");

    rebuild_work_items_from_events_for_repo(&repo)
        .expect_err("invalid source must fail before any rebuild migration");

    assert!(
        !canonical_work_items.exists(),
        "legacy WorkItems must not migrate before event validation"
    );
    assert!(!marker.exists(), "rebuild marker must remain absent");
    assert!(
        !repo_legacy.exists(),
        "home events must not migrate before all event sources validate"
    );
    assert!(
        !attributes.exists(),
        ".gitattributes must not migrate before all event sources validate"
    );
    assert_eq!(
        std::fs::read(&legacy_work_items).expect("legacy WorkItems remain"),
        legacy_work_items_before
    );
    assert_eq!(
        std::fs::read(&home_events).expect("home legacy events remain"),
        home_events_before
    );
    assert_eq!(
        std::fs::read(&invalid_shard).expect("invalid shard remains"),
        invalid_bytes
    );
    #[cfg(unix)]
    if matches!(kind, ColdInvalidShard::Symlink) {
        assert!(
            std::fs::symlink_metadata(&invalid_shard)
                .expect("symlink metadata")
                .file_type()
                .is_symlink(),
            "invalid shard symlink itself must remain unchanged"
        );
    }
}

#[test]
fn manual_rebuild_cold_malformed_shard_is_zero_mutation() {
    assert_cold_manual_rebuild_invalid_shard_is_zero_mutation(ColdInvalidShard::Malformed);
}

#[test]
fn manual_rebuild_cold_hash_mismatch_shard_is_zero_mutation() {
    assert_cold_manual_rebuild_invalid_shard_is_zero_mutation(ColdInvalidShard::HashMismatch);
}

#[cfg(unix)]
#[test]
fn manual_rebuild_cold_symlinked_shard_is_zero_mutation() {
    assert_cold_manual_rebuild_invalid_shard_is_zero_mutation(ColdInvalidShard::Symlink);
}

#[cfg(unix)]
#[test]
fn manual_rebuild_classifies_broken_store_symlink_as_invalid_data() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let events_dir = gwt_repo_local_work_events_dir(&repo);
    std::fs::create_dir_all(events_dir.parent().expect("Work parent")).expect("Work parent");
    let missing_target = workspace.path().join("missing-event-store");
    std::os::unix::fs::symlink(&missing_target, &events_dir).expect("broken store symlink");

    let error = rebuild_work_items_from_events_for_repo(&repo)
        .expect_err("a broken store symlink is invalid, not a missing source");
    match error {
        crate::error::GwtError::Io(error) => {
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData)
        }
        other => panic!("expected InvalidData, got {other}"),
    }
    assert!(!gwt_workspace_work_items_path_for_repo_path(&repo).exists());
    assert!(!gwt_repo_local_work_events_path(&repo).exists());
    assert!(!repo.join(".gitattributes").exists());
}

#[cfg(unix)]
#[test]
fn manual_rebuild_rejects_symlinked_event_store_without_mutating_projection_or_marker() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let now = "2026-08-12T04:30:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(now);
    projection.apply_event(start_event("work-symlink-preserved", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed projection");
    let projection_before = std::fs::read(&work_items_path).expect("projection bytes");
    let marker = work_items_path
        .parent()
        .unwrap()
        .join("work_items.migration.json");
    let marker_before = b"{\"version\":0,\"preserve\":true}\n";
    std::fs::write(&marker, marker_before).expect("stale marker");

    let external = workspace.path().join("external-events");
    std::fs::create_dir_all(&external).expect("external store");
    let mut outside = start_event("work-outside-manual", now);
    outside.id = "evt-outside-manual".to_string();
    let outside_path = gwt_work_event_shard_path(&external, &outside.id);
    let mut outside_bytes = serde_json::to_vec(&outside).expect("serialize outside event");
    outside_bytes.push(b'\n');
    std::fs::create_dir_all(outside_path.parent().expect("outside bucket"))
        .expect("outside bucket");
    std::fs::write(&outside_path, outside_bytes).expect("outside shard");
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    std::fs::create_dir_all(events_dir.parent().unwrap()).expect("work dir");
    std::os::unix::fs::symlink(&external, &events_dir).expect("symlink event store");

    rebuild_work_items_from_events_for_repo(&repo)
        .expect_err("manual rebuild must reject a symlinked canonical store");

    assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
    assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
}

#[cfg(unix)]
#[test]
fn manual_rebuild_rejects_symlinked_event_shard_without_mutating_projection_or_marker() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);

    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&repo);
    let now = "2026-08-12T04:35:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(now);
    projection.apply_event(start_event("work-shard-link-preserved", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed projection");
    let projection_before = std::fs::read(&work_items_path).expect("projection bytes");
    let marker = work_items_path
        .parent()
        .unwrap()
        .join("work_items.migration.json");
    let marker_before = b"{\"version\":0,\"preserve\":true}\n";
    std::fs::write(&marker, marker_before).expect("stale marker");

    let mut outside = start_event("work-outside-shard-link", now);
    outside.id = "evt-outside-shard-link".to_string();
    let external = workspace.path().join("outside-shard.jsonl");
    let mut outside_bytes = serde_json::to_vec(&outside).expect("serialize outside event");
    outside_bytes.push(b'\n');
    std::fs::write(&external, outside_bytes).expect("outside shard");
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    std::fs::create_dir_all(&events_dir).expect("event store");
    let shard = gwt_work_event_shard_path(&events_dir, &outside.id);
    std::fs::create_dir_all(shard.parent().expect("symlink bucket")).expect("symlink bucket");
    std::os::unix::fs::symlink(&external, &shard).expect("symlink shard");

    rebuild_work_items_from_events_for_repo(&repo)
        .expect_err("manual rebuild must reject a symlinked canonical shard");

    assert_eq!(std::fs::read(&work_items_path).unwrap(), projection_before);
    assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
}

#[cfg(unix)]
#[test]
fn immutable_event_writer_rejects_symlinked_store_or_parent_without_external_mutation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let now = "2026-08-12T04:40:00Z".parse::<UtcTimestamp>().unwrap();

    let root_symlink_repo = temp.path().join("root-symlink-repo");
    let root_symlink_store = gwt_repo_local_work_events_dir(&root_symlink_repo);
    std::fs::create_dir_all(root_symlink_store.parent().unwrap()).expect("repo work dir");
    let external_store = temp.path().join("external-store");
    std::fs::create_dir_all(&external_store).expect("external store");
    std::os::unix::fs::symlink(&external_store, &root_symlink_store)
        .expect("symlink canonical store");
    let root_event = start_event("work-root-symlink-writer", now);

    write_workspace_work_event_shards_to_dir(&root_symlink_store, &[root_event])
        .expect_err("writer must reject a symlinked canonical store");
    assert_eq!(
        std::fs::read_dir(&external_store).unwrap().count(),
        0,
        "writer must not publish outside the repository through the store symlink"
    );

    let parent_symlink_repo = temp.path().join("parent-symlink-repo");
    std::fs::create_dir_all(parent_symlink_repo.join(".gwt")).expect("repo metadata dir");
    let external_work = temp.path().join("external-work");
    std::fs::create_dir_all(&external_work).expect("external work dir");
    std::os::unix::fs::symlink(&external_work, parent_symlink_repo.join(".gwt/work"))
        .expect("symlink Work parent");
    let parent_store = gwt_repo_local_work_events_dir(&parent_symlink_repo);
    let parent_event = start_event("work-parent-symlink-writer", now);

    write_workspace_work_event_shards_to_dir(&parent_store, &[parent_event])
        .expect_err("writer must reject a symlinked parent directory");
    assert_eq!(
        std::fs::read_dir(&external_work).unwrap().count(),
        0,
        "writer must not create the canonical store through a parent symlink"
    );
}

#[cfg(unix)]
#[test]
fn immutable_event_writer_rejects_existing_shard_symlink_without_mutating_target() {
    let temp = tempfile::tempdir().expect("tempdir");
    let events_dir = temp.path().join("repo/.gwt/work/events");
    std::fs::create_dir_all(&events_dir).expect("event store");
    let now = "2026-08-12T04:50:00Z".parse::<UtcTimestamp>().unwrap();
    let event = start_event("work-symlink-shard-writer", now);
    let mut canonical = serde_json::to_vec(&event).expect("serialize event");
    canonical.push(b'\n');
    let external = temp.path().join("external-existing-shard.jsonl");
    std::fs::write(&external, &canonical).expect("external target");
    let shard = gwt_work_event_shard_path(&events_dir, &event.id);
    std::fs::create_dir_all(shard.parent().expect("shard bucket")).expect("shard bucket");
    std::os::unix::fs::symlink(&external, &shard).expect("existing shard symlink");
    let target_before = std::fs::read(&external).expect("target before");

    write_workspace_work_event_shards_to_dir(&events_dir, &[event])
        .expect_err("writer must reject an existing shard symlink even when bytes match");

    assert_eq!(std::fs::read(&external).unwrap(), target_before);
    assert!(std::fs::symlink_metadata(&shard)
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn manual_rebuild_ignores_writer_temp_but_rejects_other_noncanonical_entry() {
    let _guard = crate::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let _home = ScopedHome::set(home.path());
    let workspace = tempfile::tempdir().expect("workspace");
    let repo = workspace.path().join("repo");
    init_test_git_repo(&repo);
    let events_dir = gwt_repo_local_work_events_dir(&repo);
    let now = "2026-08-12T05:00:00Z".parse::<UtcTimestamp>().unwrap();
    let event = start_event("work-manual-temp", now);
    write_workspace_work_event_shards_to_dir(&events_dir, std::slice::from_ref(&event))
        .expect("canonical shard");
    let shard = gwt_work_event_shard_path(&events_dir, &event.id);
    let temp_residue = shard.with_file_name(format!(
        ".{}.create-123-00000000-0000-0000-0000-000000000000",
        shard.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&temp_residue, b"partial writer bytes").expect("temp residue");

    assert_eq!(
        rebuild_work_items_from_events_for_repo(&repo).expect("recognized temp is ignored"),
        WorkItemsRebuildOutcome::Applied
    );

    let marker = gwt_workspace_work_items_path_for_repo_path(&repo)
        .parent()
        .unwrap()
        .join("work_items.migration.json");
    std::fs::write(&marker, b"{\"version\":0}\n").expect("stale marker");
    std::fs::write(events_dir.join("notes.txt"), b"not a shard").expect("noncanonical entry");
    rebuild_work_items_from_events_for_repo(&repo)
        .expect_err("other noncanonical entries must fail closed");
}

fn backfill_source(branch: Option<&str>, worktree_path: &Path) -> WorktreeReconcileSource {
    WorktreeReconcileSource {
        branch: branch.map(str::to_string),
        worktree_path: worktree_path.to_path_buf(),
    }
}

fn seeded_work_item(
    id: &str,
    branch: Option<&str>,
    status: WorkspaceStatusCategory,
    discarded: bool,
    at: UtcTimestamp,
) -> WorkItem {
    WorkItem {
        id: id.to_string(),
        title: id.to_string(),
        intent: None,
        summary: None,
        progress_summary: None,
        status_category: status,
        owner: None,
        created_at: at,
        updated_at: at,
        completed_at: None,
        agents: Vec::new(),
        execution_containers: branch
            .map(|branch| {
                vec![WorkspaceExecutionContainerRef {
                    branch: Some(branch.to_string()),
                    worktree_path: None,
                    pr_number: None,
                    pr_url: None,
                    pr_state: None,
                }]
            })
            .unwrap_or_default(),
        board_refs: Vec::new(),
        related_work_item_ids: Vec::new(),
        events: Vec::new(),
        legacy_metadata_snapshot: None,
        legacy_metadata_authoritative: false,
        legacy_metadata_snapshot_at: None,
        duplicate_event_containers: Default::default(),
        discarded,
        discarded_at: discarded.then_some(at),
    }
}

/// SPEC-2359 Phase W-15 (FR-379/FR-380): a real worktree without any
/// matching record gets a Backfill event recorded into the worktree's own
/// repo-local event log and surfaces as an Idle (-> Paused) work item with
/// title = branch name and the canonical branch-derived work id.
#[test]
fn backfill_records_work_item_for_worktree_without_record() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let worktree = temp.path().join("repo-wt");
    fs::create_dir_all(&worktree).expect("worktree dir");
    let work_items_path = temp.path().join("works.json");
    let now = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let legacy = gwt_repo_local_work_events_path(&worktree);
    fs::create_dir_all(legacy.parent().expect("legacy parent")).expect("legacy parent");
    let legacy_bytes = b"legacy backfill history stays frozen\n";
    fs::write(&legacy, legacy_bytes).expect("seed legacy history");

    let backfilled = reconcile_worktree_work_items_paths(
        &work_items_path,
        &project_root,
        &[backfill_source(Some("work/foo"), &worktree)],
        now,
    )
    .expect("reconcile");
    assert_eq!(backfilled, 1);

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert_eq!(projection.work_items.len(), 1);
    let item = &projection.work_items[0];
    let expected_id = canonical_work_id(&project_root, Some("work/foo"), None).unwrap();
    assert_eq!(item.id, expected_id);
    assert_eq!(item.title, "work/foo");
    assert_eq!(
        item.status_category,
        WorkspaceStatusCategory::Idle,
        "backfill surfaces as Idle (rendered Paused without live agent)"
    );
    assert!(item
        .execution_containers
        .iter()
        .any(|container| container.branch.as_deref() == Some("work/foo")
            && container.worktree_path.as_deref() == Some(worktree.as_path())));

    assert_eq!(
        fs::read(&legacy).expect("read legacy history"),
        legacy_bytes,
        "reconcile must not append the legacy monolith"
    );
    let event = item.events.last().expect("backfill event");
    assert!(
        gwt_repo_local_work_event_shard_path(&worktree, &event.id).is_file(),
        "reconcile must persist backfill as a shard"
    );
    assert_eq!(event.kind, WorkEventKind::Backfill);
    assert_eq!(
        event.status_category, None,
        "backfill must not carry an explicit status so apply_event terminal \
             preservation keeps closed items closed when the event is re-ingested"
    );
    assert_eq!(
        item.owner, None,
        "a branch that names no Issue stays ownerless"
    );
}

/// Issue #4479 AC-1/AC-4: the worktree scan is the only path that materializes
/// a Work from nothing, and it used to leave `owner: null` even when the
/// container already named the Issue branch. `workspace.ensure` then refused
/// that record as an owner mismatch with `stored=<none>` and no route back.
/// The regression is pinned on the exact reported shape: one Backfill event,
/// `created_at == updated_at`, and an Issue branch.
#[test]
fn backfill_owns_the_work_when_the_worktree_branch_names_an_issue() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let worktree = temp.path().join("work-issue-4477");
    fs::create_dir_all(&worktree).expect("worktree dir");
    let work_items_path = temp.path().join("works.json");
    let now = "2026-09-16T11:37:07Z".parse::<UtcTimestamp>().unwrap();

    let backfilled = reconcile_worktree_work_items_paths(
        &work_items_path,
        &project_root,
        &[backfill_source(Some("work/issue-4477"), &worktree)],
        now,
    )
    .expect("reconcile");
    assert_eq!(backfilled, 1);

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    let item = &projection.work_items[0];
    assert_eq!(
        item.owner.as_deref(),
        Some("Issue #4477"),
        "a Work whose container points at an Issue branch must carry that owner \
         from the instant it is created"
    );
    assert_eq!(
        item.created_at, item.updated_at,
        "the reported record was never updated after creation; the owner has to \
         be right at creation, not repaired later"
    );
    assert_eq!(
        item.events.last().expect("backfill event").owner.as_deref(),
        Some("Issue #4477"),
        "the owner travels on the event, so a re-ingested copy on another \
         machine folds to the same owner"
    );
}

#[cfg(unix)]
#[test]
fn reconcile_validates_every_managed_store_path_before_legacy_event_migration() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let _home = ScopedHome::set(&home);
    let now = "2026-08-12T06:30:00Z".parse::<UtcTimestamp>().unwrap();

    for managed_parent in [".gwt", ".gwt/work"] {
        let case = managed_parent.replace('/', "-");
        let project_root = temp.path().join(format!("project-{case}"));
        let worktree = temp.path().join(format!("worktree-{case}"));
        std::fs::create_dir_all(&project_root).expect("project root");
        std::fs::create_dir_all(&worktree).expect("worktree");

        let work_items_path = temp.path().join(format!("works-{case}.json"));
        let mut projection = WorkItemsProjection::empty(now);
        projection.apply_event(start_event(&format!("work-preserved-{case}"), now));
        save_workspace_work_items_projection_to_path(&work_items_path, &projection)
            .expect("seed WorkItems");
        let work_items_before = std::fs::read(&work_items_path).expect("WorkItems bytes");

        let home_events = gwt_workspace_work_events_path_for_repo_path(&worktree);
        append_workspace_work_event_to_path(
            &home_events,
            &start_event(&format!("work-home-history-{case}"), now),
        )
        .expect("seed home legacy event");
        let home_events_before = std::fs::read(&home_events).expect("home event bytes");
        let repo_legacy = gwt_repo_local_work_events_path(&worktree);
        assert!(!repo_legacy.exists(), "cold repo legacy events");

        let external = temp.path().join(format!("external-reconcile-{case}"));
        std::fs::create_dir_all(&external).expect("external target");
        let link = worktree.join(managed_parent);
        std::fs::create_dir_all(link.parent().expect("managed parent"))
            .expect("managed parent directory");
        std::os::unix::fs::symlink(&external, &link).expect("managed parent symlink");

        reconcile_worktree_work_items_paths(
            &work_items_path,
            &project_root,
            &[backfill_source(Some(&format!("work/{case}")), &worktree)],
            now,
        )
        .expect_err("reconcile must reject the managed parent before migration");

        assert_eq!(std::fs::read(&work_items_path).unwrap(), work_items_before);
        assert_eq!(std::fs::read(&home_events).unwrap(), home_events_before);
        assert!(!repo_legacy.exists(), "events must not migrate");
        assert_eq!(
            std::fs::read_dir(&external).unwrap().count(),
            0,
            "no external mutation through {managed_parent}"
        );
    }
}

/// SPEC-2359 Phase W-15 (SC-255): repeated reconcile over the same sources
/// is idempotent — no duplicate work items and no duplicate event lines.
#[test]
fn backfill_is_idempotent_across_repeated_reconcile() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let worktree = temp.path().join("repo-wt");
    fs::create_dir_all(&worktree).expect("worktree dir");
    let work_items_path = temp.path().join("works.json");
    let now = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let sources = [backfill_source(Some("work/foo"), &worktree)];

    let first = reconcile_worktree_work_items_paths(&work_items_path, &project_root, &sources, now)
        .expect("first reconcile");
    let second =
        reconcile_worktree_work_items_paths(&work_items_path, &project_root, &sources, now)
            .expect("second reconcile");
    assert_eq!((first, second), (1, 0));

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert_eq!(projection.work_items.len(), 1);
    assert_eq!(
        read_work_event_shards(&gwt_repo_local_work_events_dir(&worktree)).len(),
        1,
        "repeated reconcile retains one immutable event shard"
    );
}

/// SPEC-2359 Phase W-15 (FR-380 idempotency): a worktree whose branch is
/// already covered by a session-keyed record (work-session-<uuid>) must not
/// be backfilled, including when the recorded branch carries an origin/
/// prefix (canonical branch identity comparison).
#[test]
fn backfill_skips_worktree_already_covered_by_session_record() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let worktree = temp.path().join("repo-wt");
    fs::create_dir_all(&worktree).expect("worktree dir");
    let work_items_path = temp.path().join("works.json");
    let now = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();

    let projection = WorkItemsProjection {
        updated_at: now,
        work_items: vec![seeded_work_item(
            "work-session-abc",
            Some("origin/work/foo"),
            WorkspaceStatusCategory::Active,
            false,
            now,
        )],
    };
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed works");

    let backfilled = reconcile_worktree_work_items_paths(
        &work_items_path,
        &project_root,
        &[backfill_source(Some("work/foo"), &worktree)],
        now,
    )
    .expect("reconcile");
    assert_eq!(backfilled, 0);
    assert!(
        !gwt_repo_local_work_events_path(&worktree).exists(),
        "no backfill event log should be created for a covered branch"
    );
}

/// Issue #8631: a worktree that changed its branch stays covered by its path,
/// however the record spells that path, and only the uncovered one is left.
#[test]
fn backfill_skips_a_worktree_that_a_record_names_by_path() {
    let temp = tempfile::tempdir().expect("tempdir");
    let now = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    let (known, unknown) = (temp.path().join("known"), temp.path().join("unknown"));
    fs::create_dir_all(&known).expect("worktree dir");
    fs::create_dir_all(&unknown).expect("worktree dir");
    let mut item = seeded_work_item(
        "work-session-abc",
        Some("work/before"),
        WorkspaceStatusCategory::Active,
        false,
        now,
    );
    item.execution_containers[0].worktree_path = Some(unknown.join("../known"));
    let projection = WorkItemsProjection {
        updated_at: now,
        work_items: vec![item],
    };
    let pending = worktree_sources_needing_backfill(
        &projection,
        &temp.path().join("repo"),
        &[
            backfill_source(Some("work/after"), &known),
            backfill_source(Some("work/new"), &unknown),
            backfill_source(Some("origin/work/new"), &known.join("again")),
        ],
    );
    let left = pending.iter().map(|(_, source)| &source.worktree_path);
    assert_eq!(left.collect::<Vec<_>>(), [&unknown]);
}

/// SPEC-2359 Phase W-15 (FR-381): a detached worktree (no branch) is never
/// backfilled.
#[test]
fn backfill_skips_detached_worktree_without_branch() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let worktree = temp.path().join("repo-wt");
    fs::create_dir_all(&worktree).expect("worktree dir");
    let work_items_path = temp.path().join("works.json");
    let now = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();

    let backfilled = reconcile_worktree_work_items_paths(
        &work_items_path,
        &project_root,
        &[backfill_source(None, &worktree)],
        now,
    )
    .expect("reconcile");
    assert_eq!(backfilled, 0);
    assert!(load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .is_none());
}

/// SPEC-2359 Phase W-15 (US-61 preservation): a terminal record (Done or
/// discarded) matching the worktree's branch is skipped entirely — no
/// event is appended and the terminal status never regresses.
#[test]
fn backfill_does_not_reopen_terminal_record() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let done_worktree = temp.path().join("repo-done");
    let discarded_worktree = temp.path().join("repo-discarded");
    fs::create_dir_all(&done_worktree).expect("worktree dir");
    fs::create_dir_all(&discarded_worktree).expect("worktree dir");
    let work_items_path = temp.path().join("works.json");
    let now = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();

    let projection = WorkItemsProjection {
        updated_at: now,
        work_items: vec![
            seeded_work_item(
                "work-session-done",
                Some("work/done"),
                WorkspaceStatusCategory::Done,
                false,
                now,
            ),
            seeded_work_item(
                "work-session-discarded",
                Some("work/discarded"),
                WorkspaceStatusCategory::Idle,
                true,
                now,
            ),
        ],
    };
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed works");

    let backfilled = reconcile_worktree_work_items_paths(
        &work_items_path,
        &project_root,
        &[
            backfill_source(Some("work/done"), &done_worktree),
            backfill_source(Some("work/discarded"), &discarded_worktree),
        ],
        now,
    )
    .expect("reconcile");
    assert_eq!(backfilled, 0);

    let reloaded = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert_eq!(reloaded.work_items.len(), 2);
    assert_eq!(
        reloaded.work_items[0].status_category,
        WorkspaceStatusCategory::Done
    );
    assert!(reloaded.work_items[1].discarded);
    assert!(!gwt_repo_local_work_events_path(&done_worktree).exists());
    assert!(!gwt_repo_local_work_events_path(&discarded_worktree).exists());
}

/// SPEC-2359 Phase W-15 (FR-380): the Backfill kind serializes as
/// snake_case "backfill" on the wire and round-trips.
#[test]
fn backfill_event_kind_serializes_as_snake_case() {
    let json = serde_json::to_string(&WorkEventKind::Backfill).expect("serialize");
    assert_eq!(json, "\"backfill\"");
    let parsed: WorkEventKind = serde_json::from_str("\"backfill\"").expect("parse");
    assert_eq!(parsed, WorkEventKind::Backfill);
}

// --- SPEC-2359 Phase W-14 (US-70 / FR-375, SC-251): transition service ---

fn legacy_event(
    work_item_id: &str,
    branch: Option<&str>,
    title: Option<&str>,
    session: Option<&str>,
    at: UtcTimestamp,
) -> WorkEvent {
    let mut event = WorkEvent::new(WorkEventKind::Update, work_item_id, at);
    event.title = title.map(str::to_string);
    event.agent_session_id = session.map(str::to_string);
    event.execution_container = branch.map(|branch| WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    event
}

/// Dropping a field that this version writes itself would lose, on the next
/// read, who recorded an event and what a recovery undid.
#[test]
fn decoding_keeps_every_field_this_version_writes() {
    let mut event = WorkEvent::new(
        WorkEventKind::Resume,
        "work-provenance",
        UtcTimestamp::from_unix_seconds(50_000).unwrap(),
    );
    event.source_operation = Some("workspace.recover".to_string());
    event.authority_class = Some(WorkAuthorityClass::PrimaryAgent);
    event.execution_generation = Some("generation-1".to_string());
    event.recovery = Some(WorkRecoveryLink {
        terminal_event_id: "event-terminal".to_string(),
        reason: "closed by mistake".to_string(),
    });
    let line = serde_json::to_vec(&event).expect("encode");

    let DecodedWorkspaceWorkEvent::Known(decoded) =
        decode_workspace_work_event_line(&line).expect("decode")
    else {
        panic!("a known kind stays readable");
    };
    assert_eq!(*decoded, event);
}

/// SPEC-2359 Phase W-16 (FR-393): a legacy mega-item whose events span
/// multiple branches is decomposed into canonical branch-keyed items.
/// Titles/agents follow each branch's events; the legacy item disappears;
/// a second run is a no-op (idempotent).
#[test]
fn legacy_multi_branch_work_item_is_decomposed_per_branch() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let work_items_path = temp.path().join("works.json");
    let t0 = "2026-06-10T10:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t1 = "2026-06-10T11:00:00Z".parse::<UtcTimestamp>().unwrap();
    let t2 = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mega_id = "0c14f2ab-9f9a-4e79-94ab-db590cf88343";
    let mut projection = WorkItemsProjection::empty(t0);
    projection.apply_event(legacy_event(
        mega_id,
        Some("develop"),
        Some("develop での調査"),
        Some("sess-dev-1"),
        t0,
    ));
    projection.apply_event(legacy_event(
        mega_id,
        Some("work/foo"),
        Some("foo の実装"),
        Some("sess-foo-1"),
        t1,
    ));
    projection.apply_event(legacy_event(
        mega_id,
        Some("origin/develop"),
        Some("develop PR 監視"),
        Some("sess-dev-2"),
        t2,
    ));
    // Branchless heartbeat: dropped with the legacy shell on decomposition.
    projection.apply_event(legacy_event(mega_id, None, None, None, t2));
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed works");

    let decomposed =
        decompose_legacy_multi_branch_work_items_paths(&work_items_path, &project_root)
            .expect("decompose");
    assert_eq!(decomposed, 1, "one legacy mega-item decomposed");

    let reloaded = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    let develop_id = canonical_work_id(&project_root, Some("develop"), None).unwrap();
    let foo_id = canonical_work_id(&project_root, Some("work/foo"), None).unwrap();
    assert!(
        reloaded.work_items.iter().all(|item| item.id != mega_id),
        "legacy mega-item must be removed"
    );
    let develop = reloaded
        .work_items
        .iter()
        .find(|item| item.id == develop_id)
        .expect("develop item");
    assert_eq!(
        develop.title, "develop PR 監視",
        "last develop event title wins (origin/develop normalizes to develop)"
    );
    assert_eq!(develop.events.len(), 2);
    let develop_sessions: Vec<_> = develop
        .agents
        .iter()
        .map(|agent| agent.session_id.as_str())
        .collect();
    assert!(develop_sessions.contains(&"sess-dev-1"));
    assert!(develop_sessions.contains(&"sess-dev-2"));
    let foo = reloaded
        .work_items
        .iter()
        .find(|item| item.id == foo_id)
        .expect("work/foo item");
    assert_eq!(foo.title, "foo の実装");
    assert_eq!(foo.agents.len(), 1);

    let second = decompose_legacy_multi_branch_work_items_paths(&work_items_path, &project_root)
        .expect("second run");
    assert_eq!(
        second, 0,
        "idempotent: canonical items are not re-decomposed"
    );
}

/// A completion records no branch. Only the legacy shell mixes unrelated
/// Works, so a Work keyed by its own branch or Session keeps its completion.
#[test]
fn decomposition_keeps_the_branchless_completion_of_an_own_work() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let at = |minute: i64| UtcTimestamp::from_unix_seconds(40_000 + minute * 60).unwrap();
    let foo_id = canonical_work_id(&project_root, Some("work/foo"), None).unwrap();
    let bar_id = canonical_work_id(&project_root, Some("work/bar"), None).unwrap();

    for (name, item_id, done_id) in [
        ("branch", foo_id.as_str(), foo_id.as_str()),
        ("session", "work-session-abc", bar_id.as_str()),
    ] {
        let work_items_path = temp.path().join(format!("{name}.json"));
        let mut projection = WorkItemsProjection::empty(at(0));
        for (minute, branch) in [(0, "work/foo"), (1, "work/bar")] {
            projection.apply_event(legacy_event(
                item_id,
                Some(branch),
                Some(branch),
                Some("sess-abc"),
                at(minute),
            ));
        }
        projection.apply_event(WorkEvent::new(WorkEventKind::Done, item_id, at(2)));
        save_workspace_work_items_projection_to_path(&work_items_path, &projection)
            .expect("seed works");

        assert_eq!(
            decompose_legacy_multi_branch_work_items_paths(&work_items_path, &project_root)
                .expect("decompose"),
            1,
            "{name}"
        );
        let reloaded = load_workspace_work_items_from_path(&work_items_path)
            .expect("load works")
            .expect("projection exists");
        let completed = reloaded
            .work_items
            .iter()
            .filter(|item| {
                item.events
                    .iter()
                    .any(|event| event.kind == WorkEventKind::Done)
            })
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(completed, [done_id], "{name}");
    }
}

/// A Work of a Session that once took over another one's branch says nothing
/// about how far that branch is now.
#[test]
fn decomposition_does_not_end_or_set_back_a_work_with_a_record_of_its_own() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let at = |minute: i64| UtcTimestamp::from_unix_seconds(40_000 + minute * 60).unwrap();
    let bar_id = canonical_work_id(&project_root, Some("work/bar"), None).unwrap();
    let work_items_path = temp.path().join("works.json");
    let mut projection = WorkItemsProjection::empty(at(0));
    let session = "work-session-abc";
    for (minute, branch) in [(0, "work/foo"), (1, "work/bar")] {
        projection.apply_event(legacy_event(
            session,
            Some(branch),
            Some("the old title"),
            None,
            at(minute),
        ));
    }
    projection.apply_event(WorkEvent::new(WorkEventKind::Done, session, at(2)));
    projection.apply_event(legacy_event(
        &bar_id,
        Some("work/bar"),
        Some("bar now"),
        Some("sess-bar"),
        at(9),
    ));
    let before = projection
        .work_items
        .iter()
        .find(|item| item.id == bar_id)
        .unwrap()
        .clone();
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed works");

    decompose_legacy_multi_branch_work_items_paths(&work_items_path, &project_root)
        .expect("decompose");
    let reloaded = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    let bar = reloaded
        .work_items
        .iter()
        .find(|item| item.id == bar_id)
        .expect("work/bar item");
    assert_eq!(bar.status_category, before.status_category, "still open");
    assert_eq!(bar.title, "bar now");
    assert_eq!(bar.updated_at, before.updated_at);
    assert_eq!(bar.completed_at, None);
    assert_eq!(
        bar.events.len(),
        2,
        "its earlier event is part of its history"
    );
}

/// A long Work keeps only its newest events. What the earlier ones said stays
/// when another branch's event leaves it.
#[test]
fn decomposition_keeps_what_a_long_work_no_longer_has_events_for() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let at = |minute: i64| UtcTimestamp::from_unix_seconds(40_000 + minute * 60).unwrap();
    let foo_id = canonical_work_id(&project_root, Some("work/foo"), None).unwrap();
    let bar_id = canonical_work_id(&project_root, Some("work/bar"), None).unwrap();
    let work_items_path = temp.path().join("works.json");
    let mut projection = WorkItemsProjection::empty(at(0));
    for (minute, branch) in [(5, "work/foo"), (6, "work/bar"), (7, "work/foo")] {
        projection.apply_event(legacy_event(&foo_id, Some(branch), None, None, at(minute)));
    }
    let item = &mut projection.work_items[0];
    item.title = "said long ago".into();
    item.owner = Some("#42".into());
    item.created_at = at(0);
    item.legacy_metadata_authoritative = true;
    item.legacy_metadata_snapshot = None;
    item.legacy_metadata_snapshot_at = Some(at(4));
    assert!(item.events_compacted_through().is_some());
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed works");

    let decompose = || {
        decompose_legacy_multi_branch_work_items_paths(&work_items_path, &project_root)
            .expect("decompose")
    };
    assert_eq!(decompose(), 1);
    let reloaded = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    let find = |id: &str| reloaded.work_items.iter().find(|item| item.id == id);
    let foo = find(&foo_id).expect("work/foo item");
    assert_eq!(foo.title, "said long ago");
    assert_eq!(foo.owner.as_deref(), Some("#42"));
    assert_eq!(foo.created_at, at(0));
    assert!(foo.events_compacted_through().is_some());
    assert_eq!(foo.events.len(), 2);
    assert_eq!(find(&bar_id).expect("work/bar item").events.len(), 1);
    assert_eq!(decompose(), 0, "a second run has nothing to do");
}

/// SPEC-2359 Phase W-16 (FR-393): single-branch items (the normal
/// work-session shape) are left untouched by the decomposition.
#[test]
fn single_branch_work_items_are_not_decomposed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let work_items_path = temp.path().join("works.json");
    let t0 = "2026-06-10T10:00:00Z".parse::<UtcTimestamp>().unwrap();

    let mut projection = WorkItemsProjection::empty(t0);
    projection.apply_event(legacy_event(
        "work-session-abc",
        Some("work/bar"),
        Some("bar の作業"),
        Some("sess-bar"),
        t0,
    ));
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("seed works");

    let decomposed =
        decompose_legacy_multi_branch_work_items_paths(&work_items_path, &project_root)
            .expect("decompose");
    assert_eq!(decomposed, 0);
    let reloaded = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert_eq!(reloaded.work_items.len(), 1);
    assert_eq!(reloaded.work_items[0].id, "work-session-abc");
}

/// SPEC-2359 Phase W-16 (FR-403 follow-up): a Backfill event is a
/// synthetic materialization marker, not activity. Re-applying one (e.g.
/// replaying a duplicated backfill line) must not advance an existing
/// item's `updated_at` — otherwise hundreds of rows collapse onto the
/// replay instant and the recency sort degenerates.
#[test]
fn backfill_event_does_not_bump_updated_at_of_existing_item() {
    let t_old = "2026-05-18T09:15:00Z".parse::<UtcTimestamp>().unwrap();
    let t_backfill = "2026-06-10T06:19:47Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(t_old);
    let mut start = WorkEvent::new(WorkEventKind::Update, "work-x", t_old);
    start.title = Some("作業中".to_string());
    projection.apply_event(start);
    assert_eq!(projection.work_items[0].updated_at, t_old);

    let mut backfill = WorkEvent::new(WorkEventKind::Backfill, "work-x", t_backfill);
    backfill.title = Some("work/x".to_string());
    projection.apply_event(backfill);

    let item = &projection.work_items[0];
    assert_eq!(
        item.updated_at, t_old,
        "backfill must not advance an existing item's updated_at"
    );
    assert_eq!(
        item.title, "作業中",
        "backfill must not overwrite a real title"
    );

    // A brand-new item still gets the backfill time as its baseline.
    let mut fresh = WorkEvent::new(WorkEventKind::Backfill, "work-new", t_backfill);
    fresh.title = Some("work/new".to_string());
    projection.apply_event(fresh);
    let fresh_item = projection
        .work_items
        .iter()
        .find(|item| item.id == "work-new")
        .expect("new item");
    assert_eq!(fresh_item.updated_at, t_backfill);
}

/// SPEC-2359 Phase W-16 (FR-403 follow-up): a backfilled worktree's
/// baseline timestamp is the worktree directory's mtime (its last real
/// activity), not "now" — otherwise every freshly materialized old
/// worktree floods the top of the recency-sorted list.
#[test]
fn backfill_uses_worktree_mtime_as_baseline_timestamp() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let worktree = temp.path().join("repo-old");
    fs::create_dir_all(&worktree).expect("worktree dir");
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_750_000_000); // 2025-06-15ish
    let dir = crate::test_support::open_directory_for_times(&worktree).expect("open dir");
    dir.set_times(fs::FileTimes::new().set_modified(old))
        .expect("set mtime");
    let work_items_path = temp.path().join("works.json");
    let now = "2026-06-10T12:00:00Z".parse::<UtcTimestamp>().unwrap();

    reconcile_worktree_work_items_paths(
        &work_items_path,
        &project_root,
        &[WorktreeReconcileSource {
            branch: Some("work/old".to_string()),
            worktree_path: worktree.clone(),
        }],
        now,
    )
    .expect("reconcile");

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    let item = &projection.work_items[0];
    assert!(
        item.updated_at < "2026-01-01T00:00:00Z".parse::<UtcTimestamp>().unwrap(),
        "baseline must be the worktree mtime (2025), not now: {}",
        item.updated_at
    );
}

/// SPEC-2359 Phase W-16 (FR-403 follow-up): for a git worktree the
/// backfill baseline is the HEAD committer time — directory mtime is
/// polluted by unrelated writes (e.g. the backfill itself creating
/// `.gwt/`), which collapsed mid-list ordering onto one instant.
#[test]
fn backfill_uses_head_commit_time_for_git_worktrees() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_root = temp.path().join("repo");
    let worktree = temp.path().join("repo-wt");
    fs::create_dir_all(&worktree).expect("worktree dir");
    for args in [
        ["init", "-q"].as_slice(),
        ["config", "user.email", "t@example.com"].as_slice(),
        ["config", "user.name", "T"].as_slice(),
    ] {
        let output = crate::process::hidden_command("git")
            .args(args)
            .current_dir(&worktree)
            .output()
            .expect("git");
        assert!(output.status.success());
    }
    let mut commit = crate::process::hidden_command("git");
    commit
        .args(["commit", "--allow-empty", "-m", "old"])
        .env("GIT_COMMITTER_DATE", "2025-06-15T00:00:00Z")
        .env("GIT_AUTHOR_DATE", "2025-06-15T00:00:00Z")
        .current_dir(&worktree);
    assert!(commit.output().expect("commit").status.success());

    let work_items_path = temp.path().join("works.json");
    let now = "2026-06-11T12:00:00Z".parse::<UtcTimestamp>().unwrap();
    reconcile_worktree_work_items_paths(
        &work_items_path,
        &project_root,
        &[WorktreeReconcileSource {
            branch: Some("work/old".to_string()),
            worktree_path: worktree.clone(),
        }],
        now,
    )
    .expect("reconcile");

    let projection = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert_eq!(
        projection.work_items[0].updated_at,
        "2025-06-15T00:00:00Z".parse::<UtcTimestamp>().unwrap(),
        "git worktree baseline is the HEAD committer time"
    );
}

// #3065: the resume context source lookup — a work item is found by
// canonical branch identity (local or origin/ prefixed), by worktree
// path, and misses cleanly for unknown containers.
#[test]
fn find_work_item_for_container_matches_branch_worktree_and_id() {
    let project_root = std::path::Path::new("/repo");
    let now = UtcTimestamp::from_unix_seconds(9_000).unwrap();
    let mut projection = WorkItemsProjection::empty(now);
    let work_id = canonical_work_id(project_root, Some("work/foo"), None).expect("canonical id");
    let mut event = WorkEvent::new(WorkEventKind::Backfill, work_id.clone(), now);
    event.title = Some("work/foo".to_string());
    event.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/foo".to_string()),
        worktree_path: Some(PathBuf::from("/wt/foo")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(event);

    let by_branch = find_work_item_for_container(&projection, project_root, Some("work/foo"), None)
        .expect("matched by branch");
    assert_eq!(by_branch.id, work_id);
    let by_remote =
        find_work_item_for_container(&projection, project_root, Some("origin/work/foo"), None)
            .expect("matched by remote-prefixed branch");
    assert_eq!(by_remote.id, work_id);
    let by_worktree = find_work_item_for_container(
        &projection,
        project_root,
        None,
        Some(std::path::Path::new("/wt/foo")),
    )
    .expect("matched by worktree path");
    assert_eq!(by_worktree.id, work_id);
    assert!(
        find_work_item_for_container(&projection, project_root, Some("work/other"), None).is_none()
    );
}

#[test]
fn find_work_item_for_container_prefers_successor_after_predecessor_heartbeat() {
    let project_root = Path::new("/repo");
    let worktree = Path::new("/wt/issue-4074");
    let now = UtcTimestamp::from_unix_seconds(9_000).unwrap();
    let predecessor_id =
        canonical_work_id(project_root, Some("work/issue-4074"), Some(worktree)).unwrap();
    let successor_id = format!(
        "work-successor-{}",
        hex::encode(sha2::Sha256::digest(predecessor_id.as_bytes()))
    );
    let mut projection = WorkItemsProjection::empty(now);
    let mut start = sample_work_event(&predecessor_id, now);
    start.owner = Some("Issue #4074".to_string());
    start.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/issue-4074".to_string()),
        worktree_path: Some(worktree.to_path_buf()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(start.clone());
    projection.apply_event(WorkEvent::new(
        WorkEventKind::Discard,
        &predecessor_id,
        now + time::Duration::seconds(1),
    ));
    let mut successor = start;
    successor.id = "successor-start".to_string();
    successor.work_item_id = successor_id.clone();
    successor.related_work_item_id = Some(predecessor_id.clone());
    successor.updated_at = now + time::Duration::seconds(2);
    projection.apply_event(successor);
    let mut predecessor_owner_upgrade = WorkEvent::new(
        WorkEventKind::Update,
        &predecessor_id,
        now + time::Duration::seconds(3),
    );
    predecessor_owner_upgrade.owner = Some("SPEC-4074".to_string());
    projection.apply_event(predecessor_owner_upgrade);
    assert_eq!(
        find_work_item_for_container(
            &projection,
            project_root,
            Some("work/issue-4074"),
            Some(worktree),
        )
        .expect("predecessor owner normalization must not break the successor link")
        .id,
        successor_id
    );
    let mut owner_upgrade = WorkEvent::new(
        WorkEventKind::Update,
        &successor_id,
        now + time::Duration::seconds(4),
    );
    owner_upgrade.owner = Some("SPEC-4074".to_string());
    projection.apply_event(owner_upgrade);
    projection.apply_event(WorkEvent::new(
        WorkEventKind::Update,
        &predecessor_id,
        now + time::Duration::seconds(5),
    ));
    assert_eq!(projection.work_items[0].id, predecessor_id);
    assert!(projection.work_items[0].discarded);
    assert_eq!(projection.work_items[0].owner.as_deref(), Some("SPEC-4074"));
    // Issue #5288 / #4249: legacy automatic repair removed the terminal
    // predecessor's container. Its stable branch ID and Start lineage still
    // identify the successor; historical path loss must not resurrect it.
    projection
        .work_items
        .iter_mut()
        .find(|item| item.id == predecessor_id)
        .unwrap()
        .execution_containers
        .clear();
    // The successor's explicit Start link remains authority after routine
    // heartbeat compaction, rather than returning to its terminal predecessor.
    for index in 0..MAX_INLINE_WORK_EVENTS + 1 {
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Update,
            &successor_id,
            now + time::Duration::seconds(index as i64 + 6),
        ));
    }
    projection.compact_inline_events();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("works.json");
    save_workspace_work_items_projection_to_path(&path, &projection).unwrap();
    let heartbeat = WorkEvent::new(
        WorkEventKind::Update,
        &successor_id,
        now + time::Duration::seconds(100),
    );
    crate::work_events_intake::ingest_work_events_content(
        &path,
        &serde_json::to_string(&heartbeat).unwrap(),
    )
    .unwrap();
    let projection = load_workspace_work_items_from_path(&path).unwrap().unwrap();

    let current = find_work_item_for_container(
        &projection,
        project_root,
        Some("work/issue-4074"),
        Some(worktree),
    )
    .expect("the successor owns the current container");
    assert_eq!(current.id, successor_id);
    assert_eq!(current.owner.as_deref(), Some("SPEC-4074"));
    assert_eq!(
        workspace_group_key_for_item(project_root, current),
        predecessor_id
    );
}

#[test]
fn audited_successor_supersession_survives_shared_intake_and_compaction() {
    let project_root = Path::new("/repo");
    let branch = "work/issue-4074";
    let now = UtcTimestamp::from_unix_seconds(9_000).unwrap();
    let predecessor_id = canonical_work_id(project_root, Some(branch), None).unwrap();
    let occupied_id = successor_work_id(&predecessor_id);
    let successor_id = successor_work_id(&occupied_id);
    let mut projection = WorkItemsProjection::empty(now);
    let mut start = sample_work_event(&predecessor_id, now);
    start.owner = Some("Issue #4074".to_string());
    start.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: Some(PathBuf::from("/wt/issue-4074")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(start.clone());
    projection.apply_event(WorkEvent::new(WorkEventKind::Done, &predecessor_id, now));
    start.id = "invalid-start".to_string();
    start.work_item_id = occupied_id.clone();
    start.owner = Some("Issue #3350".to_string());
    start.related_work_item_id = Some(predecessor_id.clone());
    projection.apply_event(start.clone());
    projection
        .work_items
        .iter_mut()
        .find(|work| work.id == occupied_id)
        .unwrap()
        .execution_containers
        .clear();
    projection.apply_event(WorkEvent::new(WorkEventKind::Done, &occupied_id, now));
    let mut audit = WorkEvent::new(
        WorkEventKind::Discard,
        &occupied_id,
        now + time::Duration::seconds(1),
    );
    audit.id = format!("superseded-{occupied_id}");
    audit.related_work_item_id = Some(predecessor_id);
    audit.execution_container = start.execution_container.clone();
    audit.bind_successor_supersession_identity().unwrap();
    start.work_item_id = successor_id.clone();
    start.id = format!("owner-successor-{successor_id}");
    start.owner = Some("Issue #4074".to_string());
    start.agent_session_id = Some("fresh-owner-session".to_string());
    start.related_work_item_id = Some(occupied_id.clone());
    start.updated_at = now + time::Duration::seconds(2);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("works.json");
    save_workspace_work_items_projection_to_path(&path, &projection).unwrap();
    // Issue #5288: an earlier container repair remains authoritative even
    // after supersession. Replaying its audit must not restore detached refs.
    let detachments = BTreeMap::from([(
        occupied_id.clone(),
        vec![audit.execution_container.clone().unwrap()],
    )]);
    let detachment_bytes = serde_json::to_vec(&detachments).unwrap();
    fs::write(container_detachments_path(&path), &detachment_bytes).unwrap();
    let content = [
        serde_json::to_string(&audit).unwrap(),
        serde_json::to_string(&start).unwrap(),
    ]
    .join("\n");
    let report = crate::work_events_intake::ingest_work_events_content(&path, &content).unwrap();
    assert_eq!(
        report.skipped_close_kind, 0,
        "structural supersession is shared lineage"
    );
    let mut projection = load_workspace_work_items_from_path(&path).unwrap().unwrap();
    assert!(projection
        .work_items
        .iter()
        .find(|work| work.id == occupied_id)
        .unwrap()
        .is_terminal());
    assert_eq!(
        projection
            .work_items
            .iter()
            .find(|work| work.id == occupied_id)
            .unwrap()
            .completed_at,
        Some(now)
    );
    for index in 0..MAX_INLINE_WORK_EVENTS + 1 {
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Update,
            &occupied_id,
            now + time::Duration::seconds(index as i64 + 3),
        ));
    }
    projection.compact_inline_events();
    let occupied = projection
        .work_items
        .iter()
        .find(|work| work.id == occupied_id)
        .unwrap();
    assert!(occupied.execution_containers.is_empty());
    assert!(
        occupied.events.contains(&audit),
        "retain supersession even when an old Start exists"
    );
    assert!(occupied.events.len() <= MAX_INLINE_WORK_EVENTS);
    save_workspace_work_items_projection_to_path(&path, &projection).unwrap();
    let heartbeat = WorkEvent::new(
        WorkEventKind::Update,
        &successor_id,
        now + time::Duration::seconds(100),
    );
    crate::work_events_intake::ingest_work_events_content(
        &path,
        &serde_json::to_string(&heartbeat).unwrap(),
    )
    .unwrap();
    let projection = load_workspace_work_items_from_path(&path).unwrap().unwrap();
    assert_eq!(
        current_work_id(&projection, project_root, Some(branch), None),
        Some(successor_id.clone())
    );
    let mut ownerless_root = projection.clone();
    ownerless_root
        .work_items
        .iter_mut()
        .find(|work| work.id == audit.related_work_item_id.as_deref().unwrap())
        .unwrap()
        .owner = None;
    assert_eq!(
        current_work_id(&ownerless_root, project_root, Some(branch), None),
        Some(successor_id.clone()),
        "audit branch identity proves the first known owner after an ownerless root",
    );
    assert_eq!(
        fs::read(container_detachments_path(&path)).unwrap(),
        detachment_bytes
    );
    // Only the exact authenticated audit may bridge an empty terminal row.
    // Ordinary closes and a foreign audit container cannot grant authority.
    for invalid in ["ordinary-discard", "foreign-audit", "nonterminal"] {
        let mut invalid_projection = projection.clone();
        let occupied = invalid_projection
            .work_items
            .iter_mut()
            .find(|work| work.id == occupied_id)
            .unwrap();
        let audit = occupied
            .events
            .iter_mut()
            .find(|event| event.is_successor_supersession())
            .unwrap();
        match invalid {
            "ordinary-discard" => audit.id = "ordinary-discard".to_string(),
            "foreign-audit" => {
                audit.execution_container.as_mut().unwrap().branch = Some("work/other".to_string())
            }
            "nonterminal" => {
                occupied.status_category = WorkspaceStatusCategory::Idle;
                occupied.completed_at = None;
                occupied.discarded = false;
            }
            _ => unreachable!(),
        }
        assert_ne!(
            current_work_id(&invalid_projection, project_root, Some(branch), None),
            Some(successor_id.clone()),
            "{invalid} must not authorize the new successor",
        );
    }
    assert!(projection
        .work_items
        .iter()
        .find(|work| work.id == occupied_id)
        .unwrap()
        .is_terminal());
}

#[test]
fn current_work_preserves_owner_authority_across_missing_historical_owner() {
    let project_root = Path::new("/repo");
    let worktree = Path::new("/wt/issue-4777");
    let branch = Some("work/issue-4777");
    let now = UtcTimestamp::from_unix_seconds(9_000).unwrap();
    let root_id = canonical_work_id(project_root, branch, Some(worktree)).unwrap();
    let middle_id = successor_work_id(&root_id);
    let latest_id = successor_work_id(&middle_id);

    for (root_owner, middle_owner, latest_owner) in [
        (Some("Issue #4777"), None, Some("SPEC-4777")),
        (Some("Issue #4777"), None, Some("SPEC-4313")),
        (Some("Issue #4777"), None, None),
        (Some("Issue #4777"), Some("SPEC-4777"), Some("SPEC #4777")),
        (None, None, Some("SPEC-4777")),
        (None, None, Some("SPEC-4313")),
    ] {
        let mut projection = WorkItemsProjection::empty(now);
        let mut start = sample_work_event(&root_id, now);
        start.owner = root_owner.map(str::to_string);
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: branch.map(str::to_string),
            worktree_path: Some(worktree.to_path_buf()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(start.clone());
        projection.apply_event(WorkEvent::new(WorkEventKind::Discard, &root_id, now));
        let mut middle = start.clone();
        middle.id = "ownerless-middle-start".to_string();
        middle.work_item_id = middle_id.clone();
        middle.related_work_item_id = Some(root_id.clone());
        middle.owner = middle_owner.map(str::to_string);
        projection.apply_event(middle);
        projection.apply_event(WorkEvent::new(WorkEventKind::Discard, &middle_id, now));
        let mut latest = start;
        latest.id = "latest-start".to_string();
        latest.work_item_id = latest_id.clone();
        latest.related_work_item_id = Some(middle_id.clone());
        latest.owner = latest_owner.map(str::to_string);
        projection.apply_event(latest);
        let before = projection.clone();
        let expected_id = if matches!(latest_owner, Some("SPEC-4777" | "SPEC #4777")) {
            &latest_id
        } else if root_owner.is_none() {
            // A historical gap cannot authorize a foreign tail.
            &middle_id
        } else {
            &root_id
        };

        assert_eq!(
            current_work_id(&projection, project_root, branch, Some(worktree)).as_ref(),
            Some(expected_id),
            "latest owner {latest_owner:?}",
        );
        assert_eq!(
            &find_work_item_for_container(&projection, project_root, branch, Some(worktree))
                .unwrap()
                .id,
            expected_id,
            "latest owner {latest_owner:?}",
        );
        assert_eq!(
            projection, before,
            "resolution must preserve historical Work"
        );
        let launched = current_work_id_for_launch(
            &projection,
            project_root,
            branch,
            Some(worktree),
            Some("SPEC-4777"),
        );
        if latest_owner == Some("SPEC-4313") {
            let error = launched.unwrap_err().to_string();
            assert!(
                error.contains("expected SPEC-4777, actual SPEC-4313"),
                "{error}"
            );
        } else {
            assert_eq!(
                launched.unwrap().as_ref(),
                Some(&latest_id),
                "authenticated launch may restore the ownerless current Work"
            );
        }
        if latest_owner.is_none() {
            projection.apply_event(WorkEvent::new(WorkEventKind::Discard, &latest_id, now));
            assert_eq!(
                current_work_id(&projection, project_root, branch, Some(worktree)).as_ref(),
                Some(&root_id),
                "an ownerless terminal tail must not become authoritative",
            );
        }
    }
}

#[test]
fn current_work_follows_authenticated_owner_successor_after_foreign_terminal_root() {
    let project = Path::new("/repo");
    let branch = Some("work/issue-2359");
    let now = UtcTimestamp::from_unix_seconds(9_000).unwrap();
    let root_id = canonical_work_id(project, branch, None).unwrap();
    let next_id = successor_work_id(&root_id);
    let mut works = WorkItemsProjection::empty(now);
    let mut start = sample_work_event(&root_id, now);
    start.owner = Some("3350".into());
    start.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: branch.map(str::to_string),
        worktree_path: Some(PathBuf::from("/wt/issue-2359")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    works.apply_event(start.clone());
    works.apply_event(WorkEvent::new(WorkEventKind::Done, &root_id, now));
    let old = works.work_items[0].clone();
    start.work_item_id = next_id.clone();
    start.related_work_item_id = Some(root_id.clone());
    start.owner = Some("SPEC-2359".into());
    start.agent_session_id = Some("fresh-owner-session".into());
    start.id = "ordinary-start".into();
    let mut ordinary = works.clone();
    ordinary.apply_event(start.clone());
    assert_eq!(
        current_work_id(&ordinary, project, branch, None),
        Some(root_id.clone()),
        "ordinary Start cannot cross a known owner boundary"
    );
    start.id = format!("owner-successor-{next_id}");
    works.apply_event(start);
    for index in 0..60 {
        let mut update = WorkEvent::new(WorkEventKind::Update, &next_id, now);
        update.id = format!("later-{index}");
        works.apply_event(update);
    }
    works.compact_inline_events();
    let reloaded: WorkItemsProjection =
        serde_json::from_slice(&serde_json::to_vec(&works).unwrap()).unwrap();
    assert_eq!(
        current_work_id(&reloaded, project, branch, None),
        Some(next_id.clone())
    );
    assert_eq!(
        current_work_id_for_launch(&reloaded, project, branch, None, Some("SPEC-2359")).unwrap(),
        Some(next_id.clone())
    );
    let mut cold = WorkItemsProjection::empty(now);
    for event in reloaded
        .work_items
        .iter()
        .flat_map(|work| work.events.iter())
    {
        cold.apply_event(event.clone());
    }
    assert_eq!(current_work_id(&cold, project, branch, None), Some(next_id));
    assert_eq!(
        reloaded.work_items.iter().find(|work| work.id == root_id),
        Some(&old),
        "foreign terminal history remains unchanged"
    );
}

#[test]
fn find_work_item_for_container_rejects_invalid_successor_authority() {
    let project_root = Path::new("/repo");
    let worktree = Path::new("/wt/issue-4074");
    let now = UtcTimestamp::from_unix_seconds(9_000).unwrap();
    let predecessor_id =
        canonical_work_id(project_root, Some("work/issue-4074"), Some(worktree)).unwrap();
    let successor_id = format!(
        "work-successor-{}",
        hex::encode(sha2::Sha256::digest(predecessor_id.as_bytes()))
    );
    for invalid in ["owner", "container", "link"] {
        let mut projection = WorkItemsProjection::empty(now);
        let mut start = sample_work_event(&predecessor_id, now);
        start.owner = Some("Issue #4074".to_string());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/issue-4074".to_string()),
            worktree_path: Some(worktree.to_path_buf()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(start.clone());
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Discard,
            &predecessor_id,
            now + time::Duration::seconds(1),
        ));
        let mut successor = start;
        successor.id = "invalid-successor-start".to_string();
        successor.work_item_id = successor_id.clone();
        successor.related_work_item_id = Some(predecessor_id.clone());
        successor.updated_at = now + time::Duration::seconds(2);
        match invalid {
            "owner" => successor.owner = Some("Issue #4313".to_string()),
            "container" => {
                successor.execution_container.as_mut().unwrap().branch =
                    Some("work/other".to_string());
            }
            "link" => successor.related_work_item_id = Some("work-unrelated".to_string()),
            _ => unreachable!(),
        }
        projection.apply_event(successor);

        let current = find_work_item_for_container(
            &projection,
            project_root,
            Some("work/issue-4074"),
            Some(worktree),
        )
        .expect("invalid successor must leave its predecessor authoritative");
        assert_eq!(current.id, predecessor_id, "invalid successor {invalid}");
        assert!(current.discarded);
    }
}

#[test]
fn work_item_latest_next_action_reads_most_recent_event() {
    let now = UtcTimestamp::from_unix_seconds(9_100).unwrap();
    let later = UtcTimestamp::from_unix_seconds(9_200).unwrap();
    let mut projection = WorkItemsProjection::empty(now);
    let mut first = WorkEvent::new(WorkEventKind::Start, "work-x", now);
    first.next_action = Some("older action".to_string());
    projection.apply_event(first);
    let mut second = WorkEvent::new(WorkEventKind::Update, "work-x", later);
    second.next_action = Some("newer action".to_string());
    projection.apply_event(second);

    assert_eq!(
        projection.work_items[0].latest_next_action(),
        Some("newer action")
    );
}

fn bleed_test_agent(session_id: &str, workspace_id: &str) -> WorkspaceAgentSummary {
    WorkspaceAgentSummary {
        session_id: session_id.to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: None,
        branch: None,
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: Some(workspace_id.to_string()),
        updated_at: UtcTimestamp::from_unix_seconds(1_000).unwrap(),
    }
}

fn bleed_resume_event(work_id: &str, seq: i64) -> WorkEvent {
    let mut event = WorkEvent::new(
        WorkEventKind::Resume,
        work_id,
        UtcTimestamp::from_unix_seconds(20_000 + seq).unwrap(),
    );
    event.title = Some("gwt-manage-pr".to_string());
    event.owner = Some("SPEC-2359".to_string());
    event.summary = Some("765 active agents".to_string());
    event.next_action = Some("merged build re-check".to_string());
    event.status_category = Some(WorkspaceStatusCategory::Active);
    event.agent_session_id = Some(format!("sess-{seq}"));
    event
}

fn bleed_backfill_event(work_id: &str, branch: &str, seq: i64) -> WorkEvent {
    let mut event = WorkEvent::new(
        WorkEventKind::Backfill,
        work_id,
        UtcTimestamp::from_unix_seconds(10_000 + seq).unwrap(),
    );
    event.title = Some(branch.to_string());
    event.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: Some(PathBuf::from(format!("/wt/{branch}"))),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    event
}

// #3065: the repair detects the bleed signature — an identical
// (title, owner, next_action) resume payload stamped onto 3+ distinct
// work items — sanitizes every event carrying the contaminated
// (title, owner) identity (resume AND pause/update stamps), re-folds the
// items, and clears the contaminated shared current projection even when
// its next_action has drifted. Idempotent: a second run is a no-op.
#[test]
fn repair_resume_owner_bleed_sanitizes_cross_item_stamp() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let current_path = temp.path().join("current.json");
    let now = UtcTimestamp::from_unix_seconds(30_000).unwrap();

    let mut projection = WorkItemsProjection::empty(now);
    for (index, branch) in ["work/a", "work/b", "work/c"].iter().enumerate() {
        let work_id = format!("work-{}-0000000{index}", branch.replace('/', "-"));
        projection.apply_event(bleed_backfill_event(&work_id, branch, index as i64));
        projection.apply_event(bleed_resume_event(&work_id, index as i64));
    }
    // A pause stamp carrying the same contaminated identity on a fourth
    // item (the work-session-* leak path) is sanitized by the pair rule.
    let mut pause = WorkEvent::new(
        WorkEventKind::Pause,
        "work-session-sess-dead",
        UtcTimestamp::from_unix_seconds(20_900).unwrap(),
    );
    pause.title = Some("gwt-manage-pr".to_string());
    pause.owner = Some("SPEC-2359".to_string());
    projection.apply_event(pause);
    // An update stamp with an agent-authored title but the contaminated
    // owner (the update/done leak) loses only its owner; the title and
    // the rest of the payload survive.
    let mut update = WorkEvent::new(
        WorkEventKind::Update,
        "work-work-d-00000003",
        UtcTimestamp::from_unix_seconds(20_950).unwrap(),
    );
    update.title = Some("agent authored title".to_string());
    update.owner = Some("SPEC-2359".to_string());
    update.status_category = Some(WorkspaceStatusCategory::Active);
    projection.apply_event(update);
    let event_ids_before: std::collections::BTreeSet<String> = projection
        .work_items
        .iter()
        .flat_map(|item| item.events.iter().map(|event| event.id.clone()))
        .collect();
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works");

    let mut current = WorkspaceProjection::default_for_project("/repo");
    current.id = "work-work-a-00000000".to_string();
    current.title = "gwt-manage-pr".to_string();
    current.owner = Some("SPEC-2359".to_string());
    // next_action drifted after the stamps were written; the pair rule
    // must still clear the identity.
    current.next_action = Some("Check Board for latest updates".to_string());
    current.status_text = "883 active agents".to_string();
    current
        .agents
        .push(bleed_test_agent("sess-1", "work-work-b-00000001"));
    for seq in 0..5 {
        current.agents.push(bleed_test_agent(
            &format!("dead-{seq}"),
            &format!("work-other-{seq}"),
        ));
    }
    save_workspace_projection_to_path(&current_path, &current).expect("save current");

    let report =
        repair_resume_owner_bleed_paths(&work_items_path, &current_path, now).expect("repair");
    assert_eq!(
        report.sanitized_events, 5,
        "3 resume stamps + 1 pause stamp + 1 owner-only update stamp"
    );
    assert!(report.cleared_current, "current.json identity cleared");

    let repaired = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    for item in &repaired.work_items {
        assert_eq!(item.owner, None, "owner cleared for {}", item.id);
        if item.id == "work-work-d-00000003" {
            assert_eq!(
                item.title, "agent authored title",
                "owner-only sanitize keeps the agent-authored title"
            );
        } else if item.id != "work-session-sess-dead" {
            assert!(
                item.title.starts_with("work/"),
                "title restored to branch name, got {}",
                item.title
            );
        }
    }
    let event_ids_after: std::collections::BTreeSet<String> = repaired
        .work_items
        .iter()
        .flat_map(|item| item.events.iter().map(|event| event.id.clone()))
        .collect();
    assert_eq!(
        event_ids_before, event_ids_after,
        "sanitized events keep their ids so the intake dedup still skips them"
    );

    let repaired_current = load_workspace_projection_from_path(&current_path)
        .expect("load current")
        .expect("current exists");
    assert_eq!(repaired_current.owner, None);
    assert_eq!(repaired_current.next_action, None);
    assert_eq!(repaired_current.agents.len(), 1, "unbacked agents purged");
    assert_eq!(repaired_current.agents[0].session_id, "sess-1");

    let second = repair_resume_owner_bleed_paths(&work_items_path, &current_path, now)
        .expect("repair rerun");
    assert_eq!(second.sanitized_events, 0, "second run is a no-op");
    assert!(!second.cleared_current);
}

// Issue #8121: the repair runs after every ingest. A compacted Work keeps only
// the newest inline events, so re-deriving it from those alone would drop its
// folded state and its compaction boundary, and every later reader would take
// the whole machine-local history for unfolded.
#[test]
fn repair_resume_owner_bleed_keeps_compacted_work_state_and_boundary() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let current_path = temp.path().join("current.json");
    let now = UtcTimestamp::from_unix_seconds(30_000).unwrap();

    let mut projection = WorkItemsProjection::empty(now);
    for (index, branch) in ["work/a", "work/b", "work/c"].iter().enumerate() {
        let work_id = format!("work-{}-0000000{index}", branch.replace('/', "-"));
        projection.apply_event(bleed_backfill_event(&work_id, branch, index as i64));
        projection.apply_event(bleed_resume_event(&work_id, index as i64));
    }
    for index in 0..(MAX_INLINE_WORK_EVENTS as i64 * 2) {
        let mut event = WorkEvent::new(
            match index {
                0 => WorkEventKind::Start,
                1 => WorkEventKind::Pause,
                2 => WorkEventKind::Resume,
                _ => WorkEventKind::Update,
            },
            "work-compacted",
            UtcTimestamp::from_unix_seconds(1_000 + index).unwrap(),
        );
        event.id = format!("compacted-{index}");
        if index == 0 {
            event.title = Some("Long running work".to_string());
            event.owner = Some("#8121".to_string());
        }
        projection.apply_event(event);
    }
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works");
    let compacted = |projection: &WorkItemsProjection| {
        projection
            .work_items
            .iter()
            .find(|item| item.id == "work-compacted")
            .cloned()
            .expect("compacted Work")
    };
    let before = compacted(
        &load_workspace_work_items_from_path(&work_items_path)
            .expect("load works")
            .expect("projection exists"),
    );
    assert!(before.events_compacted_through().is_some());
    assert_eq!(before.owner.as_deref(), Some("#8121"));

    let report =
        repair_resume_owner_bleed_paths(&work_items_path, &current_path, now).expect("repair");
    assert_eq!(report.sanitized_events, 3, "the three resume stamps");

    let repaired = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert_eq!(
        compacted(&repaired),
        before,
        "an uncontaminated compacted Work survives the repair unchanged"
    );
    for item in repaired
        .work_items
        .iter()
        .filter(|item| item.id != "work-compacted")
    {
        assert_eq!(item.owner, None, "owner cleared for {}", item.id);
    }
}

// #3065: two work items legitimately sharing the same owner/title (e.g.
// two branches working one SPEC) stay untouched — the signature requires
// 3+ distinct work items.
#[test]
fn repair_resume_owner_bleed_keeps_legitimate_duplicates_below_threshold() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let current_path = temp.path().join("current.json");
    let now = UtcTimestamp::from_unix_seconds(31_000).unwrap();

    let mut projection = WorkItemsProjection::empty(now);
    for (index, branch) in ["work/a", "work/b"].iter().enumerate() {
        let work_id = format!("work-{}-0000000{index}", branch.replace('/', "-"));
        projection.apply_event(bleed_backfill_event(&work_id, branch, index as i64));
        projection.apply_event(bleed_resume_event(&work_id, index as i64));
    }
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works");

    let report =
        repair_resume_owner_bleed_paths(&work_items_path, &current_path, now).expect("repair");
    assert_eq!(report.sanitized_events, 0);

    let untouched = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert!(
        untouched
            .work_items
            .iter()
            .all(|item| item.owner.as_deref() == Some("SPEC-2359")),
        "below-threshold duplicates keep their owner"
    );
}

/// A second and third start of one Issue get their own branches. The branch
/// names prove that the shared owner is real, so nothing leaked between them.
#[test]
fn repair_resume_owner_bleed_keeps_repeated_starts_of_one_issue() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("works.json");
    let current_path = temp.path().join("current.json");
    let now = UtcTimestamp::from_unix_seconds(31_500).unwrap();

    let mut projection = WorkItemsProjection::empty(now);
    for (index, branch) in ["work/issue-42", "work/issue-42-2", "work/issue-42-followup"]
        .iter()
        .enumerate()
    {
        let work_id = format!("work-{}-0000000{index}", branch.replace('/', "-"));
        projection.apply_event(bleed_backfill_event(&work_id, branch, index as i64));
        let mut resume = bleed_resume_event(&work_id, index as i64);
        resume.owner = Some("Issue #42".to_string());
        projection.apply_event(resume);
    }
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works");

    let report =
        repair_resume_owner_bleed_paths(&work_items_path, &current_path, now).expect("repair");
    assert_eq!(report.sanitized_events, 0);
    let kept = load_workspace_work_items_from_path(&work_items_path)
        .expect("load works")
        .expect("projection exists");
    assert!(kept
        .work_items
        .iter()
        .all(|item| item.owner.as_deref() == Some("Issue #42")));

    // The same stamp under another Issue's owner is still a leak.
    for item in &mut projection.work_items {
        for event in &mut item.events {
            if event.owner.is_some() {
                event.owner = Some("Issue #4".to_string());
            }
        }
    }
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works");
    let report =
        repair_resume_owner_bleed_paths(&work_items_path, &current_path, now).expect("repair");
    assert_eq!(report.sanitized_events, 3);
}

#[test]
fn repair_resume_owner_bleed_preserves_same_branch_successor_lifetimes() {
    let temp = tempfile::tempdir().unwrap();
    let works_path = temp.path().join("works.json");
    let current_path = temp.path().join("current.json");
    let project_root = Path::new("/repo");
    let branch = "work/issue-3287";
    let now = UtcTimestamp::from_unix_seconds(31_000).unwrap();
    let mut works = WorkItemsProjection::empty(now);
    let mut work_id = canonical_work_id(project_root, Some(branch), None).unwrap();
    let mut parent = None;
    for index in 0..3 {
        let mut start = bleed_backfill_event(&work_id, branch, index);
        start.kind = WorkEventKind::Start;
        start.owner = Some("SPEC-3287".to_string());
        start.related_work_item_id = parent.take();
        works.apply_event(start);
        let mut resume = bleed_resume_event(&work_id, index);
        resume.owner = Some("SPEC-3287".to_string());
        works.apply_event(resume);
        if index < 2 {
            works.apply_event(WorkEvent::new(WorkEventKind::Done, &work_id, now));
            parent = Some(work_id.clone());
            work_id = successor_work_id(&work_id);
        }
    }
    save_workspace_work_items_projection_to_path(&works_path, &works).unwrap();
    let mut current = WorkspaceProjection::default_for_project(project_root);
    current.id = work_id.clone();
    current.title = "gwt-manage-pr".to_string();
    current.owner = Some("SPEC-3287".to_string());
    save_workspace_projection_to_path(&current_path, &current).unwrap();

    let report = repair_resume_owner_bleed_paths(&works_path, &current_path, now).unwrap();
    assert_eq!(
        report.sanitized_events, 0,
        "successor history is one branch"
    );
    assert!(!report.cleared_current);
    let reloaded = load_workspace_work_items_from_path(&works_path)
        .unwrap()
        .unwrap();
    assert_eq!(reloaded, works, "preserve owners and terminal history");
    assert_eq!(
        current_work_id(&reloaded, project_root, Some(branch), None),
        Some(work_id),
        "ordinary canonical readers must resolve the launched successor",
    );
}

#[test]
fn repair_resume_owner_bleed_preserves_other_work_session_assignment_after_reload() {
    let temp = tempfile::tempdir().expect("tempdir");
    let works_path = temp.path().join("works.json");
    let current_path = temp.path().join("current.json");
    let now = UtcTimestamp::from_unix_seconds(31_000).unwrap();
    let mut works = WorkItemsProjection::empty(now);
    let mut current = WorkspaceProjection::default_for_project("/repo");
    current.id = "work-a".to_string();
    for (work_id, session_id) in [("work-a", "session-a"), ("work-b", "session-b")] {
        let mut event = WorkEvent::new(WorkEventKind::Start, work_id, now);
        event.agent_session_id = Some(session_id.to_string());
        works.apply_event(event);
        current.agents.push(bleed_test_agent(session_id, work_id));
    }
    save_workspace_work_items_projection_to_path(&works_path, &works).unwrap();
    save_workspace_projection_to_path(&current_path, &current).unwrap();
    drop(current);
    drop(works);

    repair_resume_owner_bleed_paths(&works_path, &current_path, now).unwrap();

    let reloaded = load_workspace_projection_from_path(&current_path)
        .unwrap()
        .unwrap();
    assert_eq!(
        reloaded
            .latest_agent_for_session("session-b")
            .and_then(|agent| agent.workspace_id.as_deref()),
        Some("work-b"),
        "restart/intake repair must preserve another Work's canonical Session assignment"
    );
}

// SPEC-3075 FR-003/FR-004: a Board status post carries the Work *status*
// (a point-in-time snapshot), not its *purpose* (identity). Its body must
// never become the Work title; only `summary` may carry the body. This is the
// structural fix for "the summary is a status snapshot, not what the Work is".
#[test]
fn board_status_body_without_title_summary_keeps_work_identity() {
    let mut projection = WorkspaceProjection::default_for_project("/repo");
    projection.title = "Workspace 要約の目的第一化".to_string();

    let entry = crate::coordination::BoardEntry::new(
        crate::coordination::AuthorKind::Agent,
        "agent-1",
        crate::coordination::BoardEntryKind::Status,
        "現在の状態: PR #3007 をマージ完了。",
        None,
        None,
        Vec::new(),
        Vec::new(),
    );

    let event = workspace_work_event_from_board_entry(&projection, &entry);

    // identity (purpose) is preserved; the status body lives only in summary.
    assert_eq!(
        event.title.as_deref(),
        Some("Workspace 要約の目的第一化"),
        "Board status body must not overwrite the Work identity (title)"
    );
    assert_eq!(
        event.summary.as_deref(),
        Some("現在の状態: PR #3007 をマージ完了。"),
        "Board body is retained as status summary only"
    );
}

// SPEC-3075: when the agent declares a purpose via `title_summary`, that is the
// identity — still independent of the status body.
#[test]
fn board_entry_title_summary_is_the_work_identity() {
    let mut projection = WorkspaceProjection::default_for_project("/repo");
    projection.title = "old projection title".to_string();

    let mut entry = crate::coordination::BoardEntry::new(
        crate::coordination::AuthorKind::Agent,
        "agent-1",
        crate::coordination::BoardEntryKind::Status,
        "現在の状態: テスト実行中。",
        None,
        None,
        Vec::new(),
        Vec::new(),
    );
    entry.title_summary = Some("認証機能の実装".to_string());

    let event = workspace_work_event_from_board_entry(&projection, &entry);

    assert_eq!(event.title.as_deref(), Some("認証機能の実装"));
    assert_eq!(event.intent.as_deref(), Some("認証機能の実装"));
    assert_eq!(event.summary.as_deref(), Some("現在の状態: テスト実行中。"));
}

// SPEC-2359 T-814 (US-86 / FR-551 / FR-552): Board history is durable on its
// own, but a Board entry may mutate Work state only after its origin resolves
// to one existing, current project+Session target. These fixtures stay at the
// end of this file so T-812 can evolve its independent transaction tests.
const SESSION_BOUND_BOARD_CURRENT_WORK_ID: &str = "work-session-bound-board-current";
const SESSION_BOUND_BOARD_TARGET_WORK_ID: &str = "work-session-bound-board-target";
const SESSION_BOUND_BOARD_VALID_SESSION_ID: &str = "session-bound-board-valid";
const SESSION_BOUND_BOARD_STALE_SESSION_ID: &str = "session-bound-board-stale";
const SESSION_BOUND_BOARD_FOREIGN_SESSION_ID: &str = "session-bound-board-foreign";

struct SessionBoundBoardFixture {
    project_root: PathBuf,
    work_event_root: PathBuf,
    current_path: PathBuf,
    work_items_path: PathBuf,
    events_path: PathBuf,
    journal_path: PathBuf,
    base_at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionBoundBoardWorkBytes {
    current: Option<Vec<u8>>,
    work_items: Option<Vec<u8>>,
    events: Option<Vec<u8>>,
    shards: Vec<WorkEventLogRecord>,
    journal: Option<Vec<u8>>,
}

fn session_bound_board_optional_bytes(path: &Path) -> Option<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("read {}: {error}", path.display()),
    }
}

fn session_bound_board_work_bytes(
    fixture: &SessionBoundBoardFixture,
) -> SessionBoundBoardWorkBytes {
    SessionBoundBoardWorkBytes {
        current: session_bound_board_optional_bytes(&fixture.current_path),
        work_items: session_bound_board_optional_bytes(&fixture.work_items_path),
        events: session_bound_board_optional_bytes(&fixture.events_path),
        shards: read_workspace_work_event_shard_records_from_dir(&gwt_repo_local_work_events_dir(
            &fixture.work_event_root,
        ))
        .expect("read canonical Work event shard bytes"),
        journal: session_bound_board_optional_bytes(&fixture.journal_path),
    }
}

fn session_bound_board_container(
    project_root: &Path,
    branch: &str,
) -> WorkspaceExecutionContainerRef {
    WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: Some(project_root.join(branch.replace('/', "-"))),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    }
}

fn session_bound_board_assigned_agent(
    project_root: &Path,
    session_id: &str,
    work_id: &str,
    branch: &str,
    updated_at: UtcTimestamp,
) -> WorkspaceAgentSummary {
    let mut agent = assigned_agent(session_id, "codex", work_id);
    agent.branch = Some(branch.to_string());
    agent.worktree_path = Some(project_root.join(branch.replace('/', "-")));
    agent.updated_at = updated_at;
    agent
}

fn session_bound_board_seed_fixture(temp: &Path) -> SessionBoundBoardFixture {
    let project_root = temp.join("repo");
    let current_path = temp.join("state/current.json");
    let work_items_path = temp.join("state/works.json");
    let events_path = project_root.join(".gwt/work/events.jsonl");
    let journal_path = temp.join("state/journal.jsonl");
    let base_at = "2026-07-22T08:00:00Z".parse::<UtcTimestamp>().unwrap();
    fs::create_dir_all(&project_root).expect("create Board test project root");

    let current_branch = "work/session-bound-board-current";
    let target_branch = "work/session-bound-board-target";
    let foreign_branch = "work/session-bound-board-foreign";
    let mut current = WorkspaceProjection::default_for_project(&project_root);
    current.id = SESSION_BOUND_BOARD_CURRENT_WORK_ID.to_string();
    current.title = "Unrelated shared current Work".to_string();
    current.summary = Some("Shared current summary must stay unchanged".to_string());
    current.owner = Some("SPEC-shared-current".to_string());
    current.updated_at = base_at;
    current.git_details = Some(GitDetails {
        branch: Some(current_branch.to_string()),
        worktree_path: Some(project_root.join("current-worktree")),
        base_branch: Some("develop".to_string()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
        pr_created_at: None,
        created_by_start_work: false,
        created_at: base_at,
    });
    current.agents = vec![
        session_bound_board_assigned_agent(
            &project_root,
            SESSION_BOUND_BOARD_VALID_SESSION_ID,
            SESSION_BOUND_BOARD_TARGET_WORK_ID,
            target_branch,
            base_at,
        ),
        session_bound_board_assigned_agent(
            &project_root,
            SESSION_BOUND_BOARD_STALE_SESSION_ID,
            SESSION_BOUND_BOARD_TARGET_WORK_ID,
            target_branch,
            base_at + time::Duration::hours(2),
        ),
        session_bound_board_assigned_agent(
            &project_root,
            SESSION_BOUND_BOARD_FOREIGN_SESSION_ID,
            "work-session-bound-board-foreign-missing",
            foreign_branch,
            base_at,
        ),
    ];
    save_workspace_projection_to_path(&current_path, &current).expect("seed shared current");

    let mut current_start = WorkEvent::new(
        WorkEventKind::Start,
        SESSION_BOUND_BOARD_CURRENT_WORK_ID,
        base_at,
    );
    current_start.id = "event-session-bound-board-current".to_string();
    current_start.title = Some("Unrelated shared current Work".to_string());
    current_start.execution_container =
        Some(session_bound_board_container(&project_root, current_branch));

    let mut target_start = WorkEvent::new(
        WorkEventKind::Start,
        SESSION_BOUND_BOARD_TARGET_WORK_ID,
        base_at,
    );
    target_start.id = "event-session-bound-board-target".to_string();
    target_start.title = Some("Board target Work".to_string());
    target_start.agent_session_id = Some(SESSION_BOUND_BOARD_VALID_SESSION_ID.to_string());
    target_start.execution_container =
        Some(session_bound_board_container(&project_root, target_branch));

    let mut stale_agent_attach = WorkEvent::new(
        WorkEventKind::Update,
        SESSION_BOUND_BOARD_TARGET_WORK_ID,
        base_at,
    );
    stale_agent_attach.id = "event-session-bound-board-stale-agent".to_string();
    stale_agent_attach.agent_session_id = Some(SESSION_BOUND_BOARD_STALE_SESSION_ID.to_string());
    stale_agent_attach.execution_container =
        Some(session_bound_board_container(&project_root, target_branch));

    record_workspace_work_events_paths(
        &work_items_path,
        &events_path,
        vec![current_start, target_start, stale_agent_attach],
    )
    .expect("seed Board Work targets");

    SessionBoundBoardFixture {
        work_event_root: project_root.join(target_branch.replace('/', "-")),
        project_root,
        current_path,
        work_items_path,
        events_path,
        journal_path,
        base_at,
    }
}

fn session_bound_board_entry(
    id: &str,
    origin_session_id: Option<&str>,
    origin_branch: &str,
    updated_at: UtcTimestamp,
) -> crate::coordination::BoardEntry {
    let mut entry = crate::coordination::BoardEntry::new(
        crate::coordination::AuthorKind::Agent,
        "agent-board-origin",
        crate::coordination::BoardEntryKind::Status,
        format!("Board milestone {id}"),
        None,
        None,
        Vec::new(),
        vec!["SPEC-board-target".to_string()],
    );
    entry.id = id.to_string();
    entry.created_at = updated_at;
    entry.updated_at = updated_at;
    entry.origin_session_id = origin_session_id.map(str::to_string);
    entry.origin_branch = Some(origin_branch.to_string());
    entry.origin_agent_id = Some("agent-board-origin".to_string());
    entry
}

fn session_bound_board_origin_cases(
    fixture: &SessionBoundBoardFixture,
) -> Vec<(&'static str, crate::coordination::BoardEntry)> {
    let target_branch = "work/session-bound-board-target";
    vec![
        (
            "valid",
            session_bound_board_entry(
                "board-session-bound-valid",
                Some(SESSION_BOUND_BOARD_VALID_SESSION_ID),
                target_branch,
                fixture.base_at + time::Duration::hours(3),
            ),
        ),
        (
            "missing",
            session_bound_board_entry(
                "board-session-bound-missing",
                None,
                target_branch,
                fixture.base_at + time::Duration::hours(3),
            ),
        ),
        (
            "invalid",
            session_bound_board_entry(
                "board-session-bound-invalid",
                Some("../unsafe-session"),
                target_branch,
                fixture.base_at + time::Duration::hours(3),
            ),
        ),
        (
            "foreign",
            session_bound_board_entry(
                "board-session-bound-foreign",
                Some(SESSION_BOUND_BOARD_FOREIGN_SESSION_ID),
                "work/session-bound-board-foreign",
                fixture.base_at + time::Duration::hours(3),
            ),
        ),
        (
            "stale",
            session_bound_board_entry(
                "board-session-bound-stale",
                Some(SESSION_BOUND_BOARD_STALE_SESSION_ID),
                target_branch,
                fixture.base_at + time::Duration::hours(1),
            ),
        ),
    ]
}

fn session_bound_board_candidate_work_event(
    projection: &WorkspaceProjection,
    work_items: &WorkItemsProjection,
    entry: &crate::coordination::BoardEntry,
) -> Option<WorkEvent> {
    resolve_workspace_work_event_from_board_entry(projection, work_items, entry)
}

fn session_bound_board_apply_entry(
    fixture: &SessionBoundBoardFixture,
    entry: &crate::coordination::BoardEntry,
) -> Result<()> {
    transact_workspace_state_at(
        &fixture.current_path,
        &fixture.work_items_path,
        &gwt_repo_local_work_events_dir(&fixture.work_event_root),
        &fixture.project_root,
        |projection, work_items, _| {
            let Some(event) =
                session_bound_board_candidate_work_event(projection, work_items, entry)
            else {
                return Ok(((), Vec::new()));
            };
            let state_cutoff = work_items
                .work_items
                .iter()
                .find(|item| item.id == event.work_item_id)
                .map(|item| item.updated_at);
            if event.work_item_id == projection.id {
                projection.record_board_milestone_with_state_cutoff(entry, state_cutoff);
            }
            Ok(((), vec![event]))
        },
    )
}

#[test]
fn session_bound_board_origin_matrix_resolves_only_valid_target() {
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = session_bound_board_seed_fixture(temp.path());
    let projection = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current")
        .expect("current exists");
    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load Work items")
        .expect("Work items exist");

    let actual = session_bound_board_origin_cases(&fixture)
        .iter()
        .map(|(case, entry)| {
            (
                *case,
                session_bound_board_candidate_work_event(&projection, &work_items, entry)
                    .map(|event| event.work_item_id),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        vec![
            (
                "valid",
                Some(SESSION_BOUND_BOARD_TARGET_WORK_ID.to_string())
            ),
            ("missing", None),
            ("invalid", None),
            ("foreign", None),
            ("stale", None),
        ],
        "only a current origin resolving to an existing target Work may produce a Work event"
    );
}

#[test]
fn session_bound_board_origin_without_target_container_remains_board_only() {
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = session_bound_board_seed_fixture(temp.path());
    let projection = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current")
        .expect("current exists");
    let mut work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load Work items")
        .expect("Work items exist");
    let target = work_items
        .work_items
        .iter_mut()
        .find(|item| item.id == SESSION_BOUND_BOARD_TARGET_WORK_ID)
        .expect("target Work item");
    target.execution_containers.clear();
    let entry = session_bound_board_origin_cases(&fixture).remove(0).1;

    assert!(
        session_bound_board_candidate_work_event(&projection, &work_items, &entry).is_none(),
        "a target without a matching execution container must remain Board-only"
    );
}

#[test]
fn session_bound_board_invalid_origins_remain_board_only_with_byte_equivalent_work_state() {
    // Tests invalid Board origin rejection and unchanged Work state, not replay.
    let _sync = TestSyncPolicy::new(true);
    for (case, entry_index) in [("missing", 1), ("invalid", 2), ("foreign", 3), ("stale", 4)] {
        let temp = tempfile::tempdir().expect("tempdir");
        let fixture = session_bound_board_seed_fixture(temp.path());
        let entry = session_bound_board_origin_cases(&fixture)
            .remove(entry_index)
            .1;
        let before = session_bound_board_work_bytes(&fixture);

        let result = session_bound_board_apply_entry(&fixture, &entry);
        let after = session_bound_board_work_bytes(&fixture);

        assert!(result.is_ok(), "{case} Board-only route must be a no-op");
        assert!(
            after == before,
            "{case} Board origin must stay Board-only without a Work event, projection mutation, or partial ref"
        );
    }
}

#[test]
fn session_bound_board_valid_origin_updates_target_work_only() {
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = session_bound_board_seed_fixture(temp.path());
    let entry = session_bound_board_origin_cases(&fixture).remove(0).1;
    let current_before = fs::read(&fixture.current_path).expect("current before");

    session_bound_board_apply_entry(&fixture, &entry).expect("valid Board origin");

    assert!(
        fs::read(&fixture.current_path).expect("current after") == current_before,
        "a valid origin targeting another Work must not mutate shared current"
    );
    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load Work items")
        .expect("Work items exist");
    let current = work_items
        .work_items
        .iter()
        .find(|item| item.id == SESSION_BOUND_BOARD_CURRENT_WORK_ID)
        .expect("shared current Work item");
    let target = work_items
        .work_items
        .iter()
        .find(|item| item.id == SESSION_BOUND_BOARD_TARGET_WORK_ID)
        .expect("target Work item");
    assert!(!current.board_refs.contains(&entry.id));
    assert!(target.board_refs.contains(&entry.id));

    let reflected = session_bound_board_work_bytes(&fixture);
    session_bound_board_apply_entry(&fixture, &entry).expect("identical Board refresh");
    assert!(
        session_bound_board_work_bytes(&fixture) == reflected,
        "the same Board revision must not append another immutable shard or rewrite Work state"
    );

    // Remote edits can retain their timestamp, so identity or time alone is
    // insufficient to distinguish a refresh from a changed Board payload.
    let mut edited = entry.clone();
    edited.body = "Edited Board milestone".to_string();
    session_bound_board_apply_entry(&fixture, &edited).expect("same-time Board edit");
    let edited_bytes = session_bound_board_work_bytes(&fixture);
    assert_eq!(edited_bytes.shards.len(), reflected.shards.len() + 1);
    let edited_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load edited Work items")
        .expect("Work items exist");
    assert_eq!(
        edited_items
            .work_items
            .iter()
            .find(|item| item.id == SESSION_BOUND_BOARD_TARGET_WORK_ID)
            .unwrap()
            .summary
            .as_deref(),
        Some(edited.body.as_str())
    );
    session_bound_board_apply_entry(&fixture, &edited).expect("edited Board refresh");
    assert!(session_bound_board_work_bytes(&fixture) == edited_bytes);

    edited.updated_at += time::Duration::hours(1);
    session_bound_board_apply_entry(&fixture, &edited).expect("newer Board revision");
    let newer = session_bound_board_work_bytes(&fixture);
    assert_eq!(newer.shards.len(), edited_bytes.shards.len() + 1);
    session_bound_board_apply_entry(&fixture, &edited).expect("newer Board refresh");
    assert!(session_bound_board_work_bytes(&fixture) == newer);

    let pause = WorkEvent::new(
        WorkEventKind::Pause,
        SESSION_BOUND_BOARD_TARGET_WORK_ID,
        edited.updated_at + time::Duration::hours(1),
    );
    record_workspace_work_events_paths(&fixture.work_items_path, &fixture.events_path, vec![pause])
        .expect("later explicit Work pause");
    assert!(
        load_workspace_work_items_from_path(&fixture.work_items_path)
            .unwrap()
            .unwrap()
            .work_items
            .iter()
            .any(|item| item.id == SESSION_BOUND_BOARD_TARGET_WORK_ID
                && item.status_category == WorkspaceStatusCategory::Idle)
    );
    let paused = session_bound_board_work_bytes(&fixture);
    session_bound_board_apply_entry(&fixture, &edited).expect("old Board after pause");
    assert!(
        session_bound_board_work_bytes(&fixture) == paused,
        "an older Board revision must not reactivate later Paused Work"
    );
}

#[test]
fn session_bound_board_store_rejects_cross_work_non_attach_mutation_byte_equivalent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = session_bound_board_seed_fixture(temp.path());
    let before = session_bound_board_work_bytes(&fixture);
    let result = transact_workspace_state_at(
        &fixture.current_path,
        &fixture.work_items_path,
        &fixture.events_path,
        &fixture.project_root,
        |_projection, _work_items, _| {
            let mut event = WorkEvent::new(
                WorkEventKind::Update,
                SESSION_BOUND_BOARD_TARGET_WORK_ID,
                fixture.base_at + time::Duration::hours(4),
            );
            event.id = "event-session-bound-board-cross-work".to_string();
            event.title = Some("Cross-Work contamination".to_string());
            event.board_entry_id = Some("board-session-bound-cross-work".to_string());
            // Deliberately no agent_session_id: this is a non-attach mutation
            // and therefore bypasses the existing stray-attach guard.
            Ok(((), vec![event]))
        },
    );
    let after = session_bound_board_work_bytes(&fixture);

    assert!(
        result.is_err(),
        "the store must reject a non-attach event targeting a Work other than the transaction principal"
    );
    assert!(
        after == before,
        "a rejected cross-Work mutation must preserve current/work/event/journal bytes"
    );
}

#[test]
fn ordinary_transaction_rejects_reserved_supersession_payload_without_authority() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = session_bound_board_seed_fixture(temp.path());
    let before = session_bound_board_work_bytes(&fixture);
    let id = successor_work_id(SESSION_BOUND_BOARD_CURRENT_WORK_ID);
    let mut audit = WorkEvent::new(WorkEventKind::Discard, &id, fixture.base_at);
    audit.id = format!("superseded-{id}");
    audit.related_work_item_id = Some(SESSION_BOUND_BOARD_CURRENT_WORK_ID.to_string());
    audit.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/issue-4074".to_string()),
        worktree_path: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    assert!(audit.is_successor_supersession());
    let result = transact_workspace_state_at(
        &fixture.current_path,
        &fixture.work_items_path,
        &fixture.events_path,
        &fixture.project_root,
        |_, _, _| Ok(((), vec![audit])),
    );
    assert!(result.is_err());
    assert_eq!(session_bound_board_work_bytes(&fixture), before);
}

#[test]
fn session_bound_board_store_rejects_orphan_board_ref_byte_equivalent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = session_bound_board_seed_fixture(temp.path());
    let before = session_bound_board_work_bytes(&fixture);
    let result = transact_workspace_state_at(
        &fixture.current_path,
        &fixture.work_items_path,
        &fixture.events_path,
        &fixture.project_root,
        |projection, _work_items, _| {
            projection
                .board_refs
                .push("board-session-bound-orphan".to_string());
            Ok(((), Vec::new()))
        },
    );
    let after = session_bound_board_work_bytes(&fixture);

    assert!(
        result.is_err(),
        "a Board ref without its authorized Work event must reject atomically"
    );
    assert!(
        after == before,
        "a rejected orphan Board ref must preserve current/work/event/journal bytes"
    );
}

#[test]
fn session_bound_board_event_uses_canonical_agent_metadata_without_provider_actor_id() {
    const RAW_PROVIDER_ACTOR_ID: &str = "provider-thread-private-sentinel-board-86";

    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = session_bound_board_seed_fixture(temp.path());
    let projection = load_workspace_projection_from_path(&fixture.current_path)
        .expect("load current")
        .expect("current exists");
    let work_items = load_workspace_work_items_from_path(&fixture.work_items_path)
        .expect("load Work items")
        .expect("Work items exist");
    let mut entry = session_bound_board_origin_cases(&fixture).remove(0).1;
    entry.origin_agent_id = Some(RAW_PROVIDER_ACTOR_ID.to_string());

    let event = session_bound_board_candidate_work_event(&projection, &work_items, &entry)
        .expect("valid Board origin");

    assert_eq!(event.agent_id.as_deref(), Some("codex"));
    assert_eq!(event.display_name.as_deref(), Some("codex"));
    assert!(
        !serde_json::to_string(&event)
            .expect("serialize Board Work event")
            .contains(RAW_PROVIDER_ACTOR_ID),
        "untrusted provider actor metadata must not enter the tracked Work event"
    );
}

#[test]
fn session_bound_board_store_rejects_reassignment_then_update_authority_escalation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = session_bound_board_seed_fixture(temp.path());
    let before = session_bound_board_work_bytes(&fixture);
    let foreign_work_id = "work-session-bound-board-reassigned-in-closure";
    let result = transact_workspace_state_at(
        &fixture.current_path,
        &fixture.work_items_path,
        &fixture.events_path,
        &fixture.project_root,
        |projection, _work_items, _| {
            assert!(projection.assign_agent(
                SESSION_BOUND_BOARD_VALID_SESSION_ID,
                foreign_work_id,
                None,
                None,
                fixture.base_at + time::Duration::hours(4),
            ));
            let mut event = WorkEvent::new(
                WorkEventKind::Update,
                foreign_work_id,
                fixture.base_at + time::Duration::hours(4),
            );
            event.agent_session_id = Some(SESSION_BOUND_BOARD_VALID_SESSION_ID.to_string());
            event.summary = Some("post-update assignment must not grant authority".to_string());
            Ok(((), vec![event]))
        },
    );
    let after = session_bound_board_work_bytes(&fixture);

    assert!(
        result.is_err(),
        "an Update must use pre-transaction assignment authority"
    );
    assert!(
        after == before,
        "rejected in-closure reassignment must preserve current/work/event/journal bytes"
    );
}

#[test]
fn issue_3777_runtime_hook_shared_cache_hit_does_not_deep_clone() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let work_items_path = tmp.path().join("works.json");
    let current_path = tmp.path().join("current.json");
    let journal_path = tmp.path().join("journal.jsonl");
    let project_root = tmp.path().join("repo");
    std::fs::create_dir_all(&project_root).expect("repo dir");
    let now = UtcTimestamp::now();
    let mut projection = WorkItemsProjection::empty(now);
    projection.apply_event(sample_work_event("work-3777", now));
    save_workspace_work_items_projection_to_path(&work_items_path, &projection)
        .expect("save works.json");
    let mut cache = WorkItemsCache::new();

    let (first, first_profile) = cache
        .load_or_synthesize_shared_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            &project_root,
        )
        .expect("first shared load");
    let (second, second_profile) = cache
        .load_or_synthesize_shared_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            &project_root,
        )
        .expect("second shared load");

    assert!(std::sync::Arc::ptr_eq(&first, &second));
    assert!(!first_profile.cache_hit);
    assert!(second_profile.cache_hit);
}

#[test]
fn execution_pr_metadata_preserves_done_and_rejects_unproven_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let works = tmp.path().join("works.json");
    let events = gwt_repo_local_work_events_dir(tmp.path());
    let now = UtcTimestamp::now();
    let mut projection = WorkItemsProjection::empty(now);
    let container = WorkspaceExecutionContainerRef {
        branch: Some("work/issue-42".into()),
        worktree_path: Some(tmp.path().to_path_buf()),
        pr_number: Some(4504),
        pr_url: Some("https://github.com/example/repo/pull/4504".into()),
        pr_state: Some("OPEN".into()),
    };
    let mut start = WorkEvent::new(WorkEventKind::Start, "delivery-work", now);
    start.owner = Some("Issue #42".into());
    start.agent_session_id = Some("delivery-session".into());
    let mut original = container.clone();
    original.pr_number = None;
    original.pr_url = None;
    original.pr_state = None;
    start.execution_container = Some(original);
    projection.apply_event(start);
    projection.apply_event(WorkEvent::new(WorkEventKind::Done, "delivery-work", now));
    let mut history = projection.work_items[0].clone();
    history.id = "removed-worktree".into();
    history.agents.clear();
    history.execution_containers[0].worktree_path = Some(tmp.path().join("removed"));
    projection.work_items.push(history);
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let write = |owner: &str, session: &str| {
        record_workspace_pr_metadata_for_execution_at(&works, &events, owner, session, &container)
    };
    assert!(write("Issue #99", "delivery-session").is_err());
    assert!(write("Issue #42", "foreign-session").is_err());
    write("Issue #42", "delivery-session").unwrap();
    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let item = saved
        .work_items
        .iter()
        .find(|item| item.id == "delivery-work")
        .unwrap();
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.execution_containers, vec![container.clone()]);
    assert_eq!(item.events.last().unwrap().kind, WorkEventKind::Pr);
    assert_eq!(
        item.events.last().unwrap().execution_container.as_ref(),
        Some(&container)
    );
    assert!(gwt_work_event_shard_path(&events, &item.events.last().unwrap().id).is_file());
    write("Issue #42", "delivery-session").unwrap();
    assert_eq!(
        load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap(),
        saved
    );
    let mut ambiguous = saved.clone();
    let mut duplicate = item.clone();
    duplicate.id = "duplicate-delivery-work".into();
    ambiguous.work_items.push(duplicate);
    save_workspace_work_items_projection_to_path(&works, &ambiguous).unwrap();
    assert!(write("Issue #42", "delivery-session").is_err());
}

#[test]
fn issue_7033_pr_metadata_uses_local_anchor_with_portable_and_other_host_containers() {
    let _env_lock = lock_test_env();
    struct RestoreCwd(PathBuf);
    impl Drop for RestoreCwd {
        fn drop(&mut self) {
            // test-hygiene: allow-unlocked-env enclosing test holds lock_test_env through restoration
            std::env::set_current_dir(&self.0).unwrap();
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let _cwd = RestoreCwd(std::env::current_dir().unwrap());
    // test-hygiene: allow-unlocked-env lock_test_env serializes process environment changes
    std::env::set_current_dir(tmp.path()).unwrap();
    let works = tmp.path().join("works.json");
    let events = gwt_repo_local_work_events_dir(tmp.path());
    let now = UtcTimestamp::now();
    let local = WorkspaceExecutionContainerRef {
        branch: Some("work/issue-7033".into()),
        worktree_path: Some(std::env::current_dir().unwrap()),
        pr_number: Some(7034),
        pr_url: Some("https://example.test/pull/7034".into()),
        pr_state: Some("MERGED".into()),
    };
    let mut projection = WorkItemsProjection::empty(now);
    for (id, path) in [
        ("local", local.worktree_path.clone().unwrap()),
        ("portable", PathBuf::from(".")),
        ("other-host", tmp.path().join("other-host/work/issue-7033")),
    ] {
        let mut event = WorkEvent::new(WorkEventKind::Start, "delivery-work", now);
        event.id = id.into();
        event.owner = Some("Issue #7033".into());
        event.agent_session_id = Some("delivery-session".into());
        let mut container = local.clone();
        container.worktree_path = Some(path);
        container.pr_state = Some("OPEN".into());
        event.execution_container = Some(container);
        projection.apply_event(event);
    }
    projection.apply_event(WorkEvent::new(WorkEventKind::Done, "delivery-work", now));
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let before = projection.work_items[0].clone();
    record_workspace_pr_metadata_for_execution_at(
        &works,
        &events,
        "Issue #7033",
        "delivery-session",
        &local,
    )
    .expect("portable alias and another host must not block delivered PR metadata");
    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let item = &saved.work_items[0];
    assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
    assert_eq!(item.execution_containers.len(), 3);
    assert!(item.execution_containers.contains(&local));
    for container in before.execution_containers.iter().skip(1) {
        assert!(item.execution_containers.contains(container));
    }
    assert!(record_workspace_pr_metadata_for_execution_at(
        &works,
        &events,
        "Issue #7033",
        "foreign-session",
        &local,
    )
    .is_err());
    let mut duplicate = item.clone();
    duplicate.id = "duplicate-work".into();
    let mut ambiguous = saved;
    ambiguous.work_items.push(duplicate);
    save_workspace_work_items_projection_to_path(&works, &ambiguous).unwrap();
    assert!(record_workspace_pr_metadata_for_execution_at(
        &works,
        &events,
        "Issue #7033",
        "delivery-session",
        &local,
    )
    .is_err());
}

#[test]
fn issue_4606_execution_pr_metadata_ignores_discarded_rows_sharing_the_container() {
    let tmp = tempfile::tempdir().unwrap();
    let works = tmp.path().join("works.json");
    let events = gwt_repo_local_work_events_dir(tmp.path());
    let now = UtcTimestamp::now();
    let mut projection = WorkItemsProjection::empty(now);
    let container = WorkspaceExecutionContainerRef {
        branch: Some("work/issue-3403".into()),
        worktree_path: Some(tmp.path().to_path_buf()),
        pr_number: Some(4605),
        pr_url: Some("https://github.com/example/repo/pull/4605".into()),
        pr_state: Some("OPEN".into()),
    };
    let mut original = container.clone();
    original.pr_number = None;
    original.pr_url = None;
    original.pr_state = None;
    let mut start = WorkEvent::new(WorkEventKind::Start, "live-work", now);
    start.owner = Some("Issue #3403".into());
    start.agent_session_id = Some("live-session".into());
    start.execution_container = Some(original.clone());
    projection.apply_event(start);
    let live = projection.work_items[0].clone();
    for n in 0..2 {
        let mut discarded = live.clone();
        discarded.id = format!("discarded-work-{n}");
        discarded.owner = None;
        discarded.discarded = true;
        projection.work_items.push(discarded);
    }
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let write = || {
        record_workspace_pr_metadata_for_execution_at(
            &works,
            &events,
            "Issue #3403",
            "live-session",
            &container,
        )
    };

    write().expect("discarded rows must not make the live row ambiguous");
    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let item = |id: &str| saved.work_items.iter().find(|item| item.id == id).unwrap();
    assert_eq!(
        item("live-work").execution_containers,
        vec![container.clone()]
    );
    assert_eq!(
        item("discarded-work-0").execution_containers,
        vec![original.clone()]
    );

    let mut two_live = saved.clone();
    let mut duplicate = item("live-work").clone();
    duplicate.id = "second-live-work".into();
    two_live.work_items.push(duplicate);
    save_workspace_work_items_projection_to_path(&works, &two_live).unwrap();
    assert!(
        write().is_err(),
        "two live rows stay ambiguous even when discarded rows are excluded"
    );
}

/// SPEC #3590 FR-020 / FR-025: a stale Work left on the same branch and
/// worktree by an earlier Session under another owner spelling must not make
/// the delivering Session's own PR record ambiguous. Only the Work that this
/// owner and Session hold is a candidate.
#[test]
fn execution_pr_metadata_ignores_a_stale_work_of_another_owner_and_session() {
    let tmp = tempfile::tempdir().unwrap();
    let works = tmp.path().join("works.json");
    let events = gwt_repo_local_work_events_dir(tmp.path());
    let now = UtcTimestamp::now();
    let mut projection = WorkItemsProjection::empty(now);
    let container = WorkspaceExecutionContainerRef {
        branch: Some("work/issue-42".into()),
        worktree_path: Some(tmp.path().to_path_buf()),
        pr_number: Some(4661),
        pr_url: Some("https://github.com/example/repo/pull/4661".into()),
        pr_state: Some("OPEN".into()),
    };
    let mut bare = container.clone();
    bare.pr_number = None;
    bare.pr_url = None;
    bare.pr_state = None;
    for (id, owner, session) in [
        ("current-work", "SPEC-42", "current-session"),
        ("stale-work", "Issue #42", "stale-session"),
    ] {
        let mut start = WorkEvent::new(WorkEventKind::Start, id, now);
        start.owner = Some(owner.into());
        start.agent_session_id = Some(session.into());
        start.execution_container = Some(bare.clone());
        projection.apply_event(start);
    }
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();

    record_workspace_pr_metadata_for_execution_at(
        &works,
        &events,
        "SPEC-42",
        "current-session",
        &container,
    )
    .expect("the owned Work is the only candidate");

    let saved = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let containers = |id: &str| {
        saved
            .work_items
            .iter()
            .find(|item| item.id == id)
            .unwrap()
            .execution_containers
            .clone()
    };
    assert_eq!(containers("current-work"), vec![container]);
    assert_eq!(containers("stale-work"), vec![bare]);
}

#[test]
fn retired_layout_blocks_default_save_and_rebuild_but_allows_canonical_residue() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_test_git_repo(&repo);
    let current = gwt_workspace_projection_path_for_repo_path(&repo);
    let works = current.with_file_name("works.json");
    let journal = current.with_file_name("journal.jsonl");
    let legacy = gwt_project_dir_for_repo_path(&repo).join("workspace/journal.jsonl");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"retained history\n").unwrap();
    let projection = WorkspaceProjection::default_for_project(&repo);
    let items = WorkItemsProjection::empty(UtcTimestamp::now());
    let event = sample_work_event("retired-event-import", UtcTimestamp::now());
    let home_events = gwt_workspace_work_events_path_for_repo_path(&repo);
    std::fs::create_dir_all(home_events.parent().unwrap()).unwrap();
    let event_bytes = format!("{}\n", serde_json::to_string(&event).unwrap());
    std::fs::write(&home_events, event_bytes.as_bytes()).unwrap();
    let repo_events = gwt_repo_local_work_events_path(&repo);
    let pending = pending_workspace_state_transaction_path(&current);
    let pending_bytes = b"{unreadable pending marker";
    std::fs::write(&pending, pending_bytes).unwrap();
    let event_root = temp.path().join("other-repo");
    init_test_git_repo(&event_root);
    let other_home_events = gwt_workspace_work_events_path_for_repo_path(&event_root);
    std::fs::create_dir_all(other_home_events.parent().unwrap()).unwrap();
    std::fs::write(&other_home_events, event_bytes.as_bytes()).unwrap();
    for result in [
        load_or_default_workspace_projection_from_path(&current, temp.path()).map(|_| ()),
        load_workspace_work_items_from_path(&works).map(|_| ()),
        load_recent_workspace_journal_entries_from_path(&journal, 10).map(|_| ()),
        save_workspace_projection_to_path(&current, &projection),
        save_workspace_work_items_projection_to_path(&works, &items),
        save_workspace_work_items_projection_after_rebuild(&works, &items),
        transact_workspace_state(&repo, |_, _, _| Ok(((), Vec::new()))),
        record_workspace_work_event(&repo, event),
        rebuild_work_items_from_events_for_repo(&repo).map(|_| ()),
        update_workspace_projection_with_journal_for_work_event_root(
            &repo,
            &event_root,
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: None,
                progress_summary: None,
                agent_session_id: None,
                agent_current_focus: None,
                agent_title_summary: None,
            },
            TrackedWorkEventPolicy::Persist,
        )
        .map(|_| ()),
    ] {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("v9.106.0"), "{error}");
    }
    assert_eq!(
        std::fs::read(&pending).unwrap(),
        pending_bytes,
        "retired admission must precede pending-marker quarantine"
    );
    assert!(!current.exists());
    assert!(!works.exists());
    assert!(!journal.exists());
    assert!(
        !repo_events.exists(),
        "retired admission must precede HOME event copy"
    );
    assert!(!gwt_repo_local_work_events_dir(&repo).exists());
    assert!(!gwt_repo_local_work_events_path(&event_root).exists());
    assert!(!gwt_repo_local_work_events_dir(&event_root).exists());
    assert!(!event_root.join(".gitattributes").exists());
    assert_eq!(
        std::fs::read(&other_home_events).unwrap(),
        event_bytes.as_bytes()
    );
    assert!(!repo.join(".gitattributes").exists());
    assert_eq!(std::fs::read(&home_events).unwrap(), event_bytes.as_bytes());
    assert_eq!(std::fs::read(&legacy).unwrap(), b"retained history\n");

    // Simulate operator recovery and the relay release completing migration.
    std::fs::remove_file(&pending).unwrap();
    std::fs::create_dir_all(current.parent().unwrap()).unwrap();
    std::fs::write(&current, serde_json::to_vec(&projection).unwrap()).unwrap();
    std::fs::write(&works, serde_json::to_vec(&items).unwrap()).unwrap();
    std::fs::write(&journal, b"").unwrap();
    load_or_default_workspace_projection_from_path(&current, temp.path()).unwrap();
    save_workspace_projection_to_path(&current, &projection).unwrap();
    save_workspace_work_items_projection_after_rebuild(&works, &items).unwrap();
    assert_eq!(std::fs::read(&legacy).unwrap(), b"retained history\n");
}

#[test]
fn retired_layout_transaction_refuses_before_markers_receipts_or_events() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(temp.path());
    let current = temp.path().join("workspace/current.json");
    let works = current.with_file_name("work_items.json");
    let events = temp.path().join("events.jsonl");
    let operation_id = "retired-operation";
    let now = UtcTimestamp::now();
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: 3,
        transaction_id: Some("retired-transaction".to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some("missing".to_string()),
        work_items_precondition: Some("missing".to_string()),
        projection: WorkspaceProjection::default_for_project(temp.path()),
        work_items: Some(WorkItemsProjection::empty(now)),
        events_path: Some(events.clone()),
        events: vec![sample_work_event("retired-replay", now)],
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: Some(ExternalWorkspaceCommit {
            operation_id: operation_id.to_string(),
            phase: ExternalWorkspaceCommitPhase::Committed,
            reconciliation_work_items_path: None,
        }),
    };
    let receipt = ExternalWorkspaceCommitReceipt {
        version: EXTERNAL_WORKSPACE_COMMIT_RECEIPT_VERSION,
        operation_id: operation_id.to_string(),
        current_path: current.clone(),
        work_items_path: works.clone(),
        transaction_id: transaction.transaction_id.clone().unwrap(),
        transaction_payload_hash: external_workspace_transaction_payload_hash(&transaction)
            .unwrap(),
        resolution: ExternalWorkspaceCommitResolution::Committed,
    };
    let receipt_path = external_workspace_commit_receipt_path(&current, &works, operation_id);
    let receipt_bytes = serde_json::to_vec(&receipt).unwrap();
    std::fs::create_dir_all(receipt_path.parent().unwrap()).unwrap();
    std::fs::write(&receipt_path, &receipt_bytes).unwrap();

    // A committed receipt with no pending marker used to replay the callback
    // without ever entering the projection writers or transaction apply path.
    let mut callback_ran = false;
    let result = resolve_workspace_state_external_commit_at_locked_with_commit_hook(
        &current,
        &works,
        operation_id,
        ExternalWorkspaceCommitDecision::Commit,
        &[],
        None,
        |_| {
            callback_ran = true;
            Ok(())
        },
    );
    let error = result.unwrap_err();
    assert!(error.to_string().contains("v9.106.0"), "{error}");
    assert!(!callback_ran);
    assert_eq!(std::fs::read(&receipt_path).unwrap(), receipt_bytes);

    // The same refusal applies while the committed transaction is still pending.
    let marker = pending_workspace_state_transaction_path(&current);
    let marker_bytes = serde_json::to_vec(&transaction).unwrap();
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, &marker_bytes).unwrap();
    let error = resolve_workspace_state_external_commit_at(
        &current,
        &works,
        operation_id,
        ExternalWorkspaceCommitDecision::Commit,
    )
    .unwrap_err();
    assert!(error.to_string().contains("v9.106.0"), "{error}");
    assert_eq!(std::fs::read(&receipt_path).unwrap(), receipt_bytes);
    assert_eq!(std::fs::read(&marker).unwrap(), marker_bytes);
    assert!(!current.exists());
    assert!(!works.exists());
    assert!(!events.exists());

    // Saving current.json locks a synthetic workspace/works.json target.
    let malformed = b"{unreadable legacy pending marker";
    std::fs::write(&marker, malformed).unwrap();
    let error = save_workspace_projection_to_path(&current, &transaction.projection).unwrap_err();
    assert!(error.to_string().contains("v9.106.0"), "{error}");
    assert_eq!(std::fs::read(&marker).unwrap(), malformed);
}

#[test]
fn external_recovery_snapshot_checks_payload_and_preserves_committed_receipts() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(home.path());
    let repo = home.path().join("repo");
    init_test_git_repo(&repo);
    let current = gwt_workspace_projection_path_for_repo_path(&repo);
    let works = gwt_workspace_work_items_path_for_repo_path(&repo);
    let projection = WorkspaceProjection::default_for_project(&repo);
    save_workspace_projection(&repo, &projection).unwrap();
    let mut event = WorkEvent::new(WorkEventKind::Resume, &projection.id, UtcTimestamp::now());
    event.owner = Some("Issue #5012".into());
    event.agent_session_id = Some("repair-target".into());
    event.execution_container = Some(WorkspaceExecutionContainerRef {
        worktree_path: Some(repo.clone()),
        branch: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    for (operation_id, committed) in [
        ("cancel-before-repair", false),
        ("commit-before-crash", true),
    ] {
        transact_workspace_state_with_commit(
            &repo,
            operation_id,
            |_, _, _| Ok(((), vec![event.clone()])),
            || Err(GwtError::Other("lost external response".into())),
        )
        .unwrap_err();
        let marker = pending_workspace_state_transaction_path(&current);
        let before = fs::read(&marker).unwrap();
        let transaction: PendingWorkspaceStateTransaction =
            serde_json::from_slice(&before).unwrap();
        let coordinator =
            pending_workspace_state_transaction_coordinator_path(&transaction).unwrap();
        if !committed {
            // Only the coordinator may survive a partial marker publication.
            for path in pending_workspace_state_transaction_paths(&transaction) {
                if path != coordinator {
                    fs::remove_file(path).unwrap();
                }
            }
        }
        let recovery = inspect_workspace_state_external_commit_recovery(&repo)
            .unwrap()
            .unwrap();
        if !committed {
            assert!(!marker.exists(), "inspection must not recreate markers");
            assert_eq!(fs::read(&coordinator).unwrap(), before);
            write_workspace_state_transaction_markers(&transaction, false).unwrap();
        }
        assert_eq!(recovery.operation_id, operation_id);
        assert_eq!(recovery.owner, "Issue #5012");
        assert_eq!(recovery.session_id, "repair-target");
        assert_eq!(recovery.work_id, projection.id);
        assert_eq!(recovery.resolution, None);
        let mut changed = recovery.clone();
        changed.transaction_payload_hash = "different payload".into();
        assert!(resolve_workspace_state_external_commit_recovery(&changed).is_err());
        changed = recovery.clone();
        changed.owner = "Issue #5013".into();
        assert!(resolve_workspace_state_external_commit_recovery(&changed).is_err());
        assert_eq!(fs::read(&marker).unwrap(), before);
        assert!(!external_workspace_commit_receipt_path(&current, &works, operation_id).exists());
        let expected = if committed {
            // Commit became durable before the Prepared marker was promoted.
            persist_external_workspace_commit_receipt(
                &current,
                &works,
                operation_id,
                &transaction,
                ExternalWorkspaceCommitResolution::Committed,
            )
            .unwrap();
            assert!(resolve_workspace_state_external_commit_recovery(&recovery).is_err());
            inspect_workspace_state_external_commit_recovery(&repo)
                .unwrap()
                .unwrap()
        } else {
            recovery
        };
        let resolution = if committed {
            ExternalWorkspaceCommitResolution::Committed
        } else {
            ExternalWorkspaceCommitResolution::Rejected
        };
        assert_eq!(expected.resolution, committed.then_some(resolution));
        assert_eq!(
            resolve_workspace_state_external_commit_recovery(&expected).unwrap(),
            resolution
        );
        assert!(!marker.exists());
        assert_eq!(
            resolve_workspace_state_external_commit_recovery(&expected).unwrap(),
            resolution
        );
        let mut wrong_receipt = expected.clone();
        wrong_receipt.transaction_id = "different transaction".into();
        assert!(resolve_workspace_state_external_commit_recovery(&wrong_receipt).is_err());
        assert!(inspect_workspace_state_external_commit_recovery(&repo)
            .unwrap()
            .is_none());
    }
}

#[test]
fn guarded_external_recovery_rejects_foreign_owner_without_mutation() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(home.path());
    let repo = home.path().join("repo");
    init_test_git_repo(&repo);
    let current = gwt_workspace_projection_path_for_repo_path(&repo);
    let works = gwt_workspace_work_items_path_for_repo_path(&repo);
    let operation_id = "guarded-recovery";
    let projection = WorkspaceProjection::default_for_project(&repo);
    let work_id = projection.id.clone();
    save_workspace_projection(&repo, &projection).unwrap();
    let mut event = WorkEvent::new(WorkEventKind::Resume, &work_id, UtcTimestamp::now());
    event.owner = Some("Issue #4854".into());
    event.agent_session_id = Some("guarded-session".into());
    event.execution_container = Some(WorkspaceExecutionContainerRef {
        worktree_path: Some(repo.clone()),
        branch: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    let staged = transact_workspace_state_with_commit(
        &repo,
        operation_id,
        |_, _, _| Ok(((), vec![event])),
        || Err(GwtError::Other("lost external response".into())),
    )
    .unwrap_err();
    assert!(
        staged.to_string().contains("lost external response"),
        "{staged}"
    );
    let marker = pending_workspace_state_transaction_path(&current);
    let marker_before = fs::read(&marker).unwrap();
    let authority = ExternalWorkspaceCommitAuthority {
        owner: "Issue #4855",
        session_id: "guarded-session",
        worktree_path: &repo,
        work_id: Some(&work_id),
    };
    let error = resolve_workspace_state_external_commit_for_authority(
        &repo,
        operation_id,
        ExternalWorkspaceCommitDecision::Commit,
        &authority,
    )
    .unwrap_err();
    assert!(error.to_string().contains("authority"), "{error}");
    assert_eq!(fs::read(&marker).unwrap(), marker_before);
    assert!(!external_workspace_commit_receipt_path(&current, &works, operation_id).exists());
    let authority = ExternalWorkspaceCommitAuthority {
        owner: "Issue #4854",
        ..authority
    };
    assert_eq!(
        resolve_workspace_state_external_commit_for_authority(
            &repo,
            operation_id,
            ExternalWorkspaceCommitDecision::Commit,
            &authority,
        )
        .unwrap(),
        ExternalWorkspaceCommitResolution::Committed,
    );
}

/// The CI flake behind `session_bound_board_origin_without_target_container_remains_board_only`:
/// another transaction's coordinator in the shared global directory was being
/// deleted while a second handle still had it open. Windows keeps such a file
/// listed but delete-pending, every open fails with os error 5, and the scan
/// used to abort an unrelated Work write with `PermissionDenied`.
#[cfg(windows)]
#[test]
fn coordinator_scan_waits_out_a_foreign_marker_pending_delete() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = crate::test_support::ScopedGwtHome::set(temp.path().join("home"));
    let coordinator_dir =
        crate::paths::gwt_home().join(WORKSPACE_STATE_TRANSACTION_COORDINATOR_DIR);
    fs::create_dir_all(&coordinator_dir).expect("create global coordinator dir");
    let marker = coordinator_dir.join("foreign-transaction.json");
    fs::write(&marker, br#"{"foreign":true}"#).expect("seed foreign coordinator");

    // Delete the marker with classic (non-POSIX) disposition through a handle
    // that stays open: Windows keeps it listed but delete-pending until that
    // handle closes, exactly the state the CI scan met.
    let holder = delete_pending_marker_handle(&marker);
    let direct = fs::read(&marker).expect_err("a delete-pending marker cannot be opened");
    assert_eq!(direct.raw_os_error(), Some(5), "{direct:?}");

    let released = std::rc::Rc::new(std::cell::Cell::new(false));
    let released_by_hook = released.clone();
    coordinator_read_retry_hook::set(move || {
        drop(holder);
        released_by_hook.set(true);
    });

    let found = discover_pending_workspace_state_transaction_coordinators(&[temp
        .path()
        .join("state/works.json")])
    .expect("a marker mid-removal must not fail the scan");

    assert!(
        found.is_empty(),
        "a removed foreign marker is absent: {found:?}"
    );
    assert!(
        released.get(),
        "the scan must have met the delete-pending marker and retried"
    );
    assert!(
        !marker.exists(),
        "the marker is gone once its last handle closes"
    );
}

#[cfg(windows)]
fn delete_pending_marker_handle(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{GENERIC_READ, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let file = fs::OpenOptions::new()
        .access_mode(DELETE.0 | GENERIC_READ.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .open(path)
        .expect("open marker for deletion");
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the handle is owned by `file`, which outlives the call, and the
    // buffer is a correctly sized FILE_DISPOSITION_INFO.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .expect("mark marker delete-pending");
    file
}

/// Issue #5208: a contender for `works.lock` used to wait forever when the
/// caller set no operation deadline, so one long holder silently stalled every
/// Work writer. Exercise the fallback deadline without depending on OS scheduling.
#[test]
fn work_items_lock_wait_without_ambient_deadline_is_bounded() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    std::fs::create_dir_all(work_items_path.parent().unwrap()).expect("project-state dir");
    let holder = crate::operation_deadline::NamedFileLock::acquire_quiet(
        &work_items_path.with_extension("lock"),
        WORKSPACE_WORK_ITEMS_LOCK_OPERATION,
    )
    .expect("hold works.lock");

    let (sender, receiver) = std::sync::mpsc::channel();
    let contender_path = work_items_path.clone();
    std::thread::spawn(move || {
        // Holder diagnostics are covered by the observed-contention test in
        // operation_deadline; this zero budget must expire before probing.
        let _clock =
            crate::operation_deadline::ScopedOperationClock::set(std::time::Instant::now());
        WORKSPACE_WORK_ITEMS_LOCK_WAIT_OVERRIDE
            .with(|wait| wait.set(Some(std::time::Duration::ZERO)));
        let result = with_workspace_work_items_lock(&contender_path, || Ok(()));
        let _ = sender.send(result.map_err(|error| error.to_string()));
    });

    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("works.lock acquisition must not wait forever");
    let message = result.expect_err("a held works.lock must refuse after the bound");
    assert!(message.contains("deadline expired"), "{message}");
    assert!(
        message.contains(WORKSPACE_WORK_ITEMS_LOCK_OPERATION),
        "{message}"
    );
    assert!(
        message.contains("lock_contention=not_observed"),
        "the fallback deadline must expire before probing: {message}"
    );
    drop(holder);
    with_workspace_work_items_lock(&work_items_path, || Ok(()))
        .expect("a released works.lock is available again");
}

/// Issue #5208: the Work items locks are per-handle OS locks, so a thread
/// that re-acquired one it already held waited on itself forever. Refuse it.
#[test]
fn work_items_lock_reacquired_on_the_same_thread_is_refused_instead_of_deadlocking() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_items_path = temp.path().join("project-state/works.json");
    std::fs::create_dir_all(work_items_path.parent().unwrap()).expect("project-state dir");

    let (sender, receiver) = std::sync::mpsc::channel();
    let nested_path = work_items_path.clone();
    std::thread::spawn(move || {
        let result = with_workspace_work_items_lock(&nested_path, || {
            let nested = with_workspace_work_items_lock(&nested_path, || Ok(()));
            Ok(nested.map_err(|error| error.to_string()))
        });
        let _ = sender.send(result.map_err(|error| error.to_string()));
    });

    let nested = receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("a nested works.lock acquisition must not self-deadlock")
        .expect("the outer acquisition succeeds");
    let message = nested.expect_err("the nested acquisition must be refused");
    assert!(message.contains("already held by this thread"), "{message}");
    with_workspace_work_items_lock(&work_items_path, || Ok(()))
        .expect("the outer lock and its registration are released");
}

#[test]
fn exact_close_confirmation_survives_compacted_done_and_prior_pauses() {
    let _guard = lock_test_env();
    for pause_count in [0, 3] {
        let temp = tempfile::tempdir().unwrap();
        let works = temp.path().join("works.json");
        let closes = temp.path().join("work-events-closed.jsonl");
        let start = UtcTimestamp::now();
        let mut projection = WorkItemsProjection::empty(start);
        // The local lifecycle log also stores Board references. Their exact
        // accepted identity must survive compaction just like Pause and Done.
        let mut board_ref = WorkEvent::new(
            WorkEventKind::Update,
            "exact-close-work",
            start - time::Duration::seconds(1),
        );
        board_ref.board_entry_id = Some("accepted-local-board-ref".into());
        projection.apply_event(board_ref.clone());
        let mut accepted_closes = vec![board_ref];
        for index in 0..pause_count {
            let event = WorkEvent::new(
                WorkEventKind::Pause,
                "exact-close-work",
                start + time::Duration::seconds(index),
            );
            projection.apply_event(event.clone());
            accepted_closes.push(event);
        }
        let done = WorkEvent::new(
            WorkEventKind::Done,
            "exact-close-work",
            start + time::Duration::seconds(pause_count),
        );
        projection.apply_event(done.clone());
        accepted_closes.push(done);
        append_workspace_work_events_to_path(&closes, &accepted_closes).unwrap();
        if pause_count == 0 {
            // Older persisted projections may exceed the cap; decode compacts
            // before a writer sees them, so capture their accepted raw prefix.
            for index in 1..=99 {
                projection.apply_event(WorkEvent::new(
                    WorkEventKind::Update,
                    "exact-close-work",
                    start + time::Duration::seconds(index),
                ));
            }
            fs::write(&works, serde_json::to_vec_pretty(&projection).unwrap()).unwrap();
            let decoded = load_workspace_work_items_from_path(&works)
                .unwrap()
                .unwrap();
            save_workspace_work_items_projection_to_path(&works, &decoded).unwrap();
        } else {
            save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
            for index in 1..=99 {
                let mut current = load_workspace_work_items_from_path(&works)
                    .unwrap()
                    .unwrap();
                current.apply_event(WorkEvent::new(
                    WorkEventKind::Update,
                    "exact-close-work",
                    start + time::Duration::seconds(pause_count + index),
                ));
                save_workspace_work_items_projection_to_path(&works, &current).unwrap();
            }
        }
        let stored = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let item = &stored.work_items[0];
        assert_eq!(item.events.len(), MAX_INLINE_WORK_EVENTS);
        assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
        assert!(item
            .events
            .iter()
            .any(|event| event.kind == WorkEventKind::Done));
        let works_before = fs::read(&works).unwrap();
        let closes_before = fs::read(&closes).unwrap();
        validate_exact_work_machine_local_close_events_read_only(item, &works, &closes)
            .expect("accepted close identities must survive projection compaction");
        assert_eq!(fs::read(&works).unwrap(), works_before);
        assert_eq!(fs::read(&closes).unwrap(), closes_before);
    }
}

struct CloseProofRepairFixture {
    works: PathBuf,
    closes: PathBuf,
    sources: Vec<crate::work_events_intake::SharedWorkEventsSource>,
    done: WorkEvent,
}

impl CloseProofRepairFixture {
    fn new(directory: &Path, compacted: bool) -> Self {
        let works = directory.join("works.json");
        let closes = directory.join("work-events-closed.jsonl");
        let at = UtcTimestamp::from_unix_seconds(20_000).unwrap();
        let start = WorkEvent::new(WorkEventKind::Start, "proof-repair-work", at);
        let mut done = WorkEvent::new(
            WorkEventKind::Done,
            &start.work_item_id,
            at + time::Duration::seconds(1),
        );
        done.status_category = Some(WorkspaceStatusCategory::Done);
        let mut projection = WorkItemsProjection::empty(at);
        projection.apply_event(start.clone());
        let mut local = Vec::new();
        if compacted {
            let mut board_ref = WorkEvent::new(WorkEventKind::Update, &start.work_item_id, at);
            board_ref.board_entry_id = Some("compacted-local-board-ref".into());
            projection.apply_event(board_ref.clone());
            local.push(board_ref);
        }
        projection.apply_event(done.clone());
        let mut shared = vec![start];
        if compacted {
            for index in 0..=super::super::MAX_INLINE_WORK_EVENTS {
                let update = WorkEvent::new(
                    WorkEventKind::Update,
                    &done.work_item_id,
                    at + time::Duration::seconds(index as i64 + 2),
                );
                projection.apply_event(update.clone());
                shared.push(update);
            }
        }
        save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
        if compacted {
            // Model a projection compacted before current-close retention.
            let mut legacy = load_workspace_work_items_from_path(&works)
                .unwrap()
                .unwrap();
            legacy.work_items[0]
                .events
                .retain(|event| event.id != done.id);
            let bytes = serde_json::to_vec_pretty(&legacy).unwrap();
            let proof_path = workspace_close_projection_proofs_path(&works);
            let mut proofs: CloseProjectionProofs =
                serde_json::from_slice(&fs::read(&proof_path).unwrap()).unwrap();
            proofs.snapshots.last_mut().unwrap().projection_hash = close_projection_hash(&bytes);
            fs::write(&works, bytes).unwrap();
            fs::write(&proof_path, serde_json::to_vec(&proofs).unwrap()).unwrap();
        }
        local.push(done.clone());
        append_workspace_work_events_to_path(&closes, &local).unwrap();
        let content = shared
            .iter()
            .map(|event| format!("{}\n", serde_json::to_string(event).unwrap()))
            .collect::<String>();
        Self {
            works,
            closes,
            sources: vec![crate::work_events_intake::SharedWorkEventsSource::new(
                content, None,
            )],
            done,
        }
    }

    fn bytes(&self) -> Vec<Option<Vec<u8>>> {
        [
            self.works.clone(),
            workspace_close_projection_proofs_path(&self.works),
            self.closes.clone(),
            pending_workspace_state_transaction_path_for_work_items(&self.works),
        ]
        .iter()
        .map(|path| fs::read(path).ok())
        .collect()
    }
}

#[test]
fn close_event_projection_digest_matches_legacy_timestamp_bytes() {
    let mut event = WorkEvent::new(
        WorkEventKind::Done,
        "work-id",
        "2026-11-18T06:00:00.007980Z".parse().unwrap(),
    );
    event.progress_summary = Some("closed".to_string());
    event.agent_session_id = Some("session".to_string());

    assert_eq!(
        close_event_projection_digest(&event).unwrap(),
        "4a474244f01646c4b798d5ee1db9a6dd2e5087bf47582afdf11e7015099e79ba"
    );
}

#[test]
fn close_proof_repair_replays_accepted_compacted_history() {
    let _guard = lock_test_env();
    for proof_gap in ["missing", "stale", "omitted", "omitted-update"] {
        let temp = tempfile::tempdir().unwrap();
        let fixture = CloseProofRepairFixture::new(temp.path(), true);
        let proof_path = workspace_close_projection_proofs_path(&fixture.works);
        if proof_gap == "missing" {
            fs::remove_file(&proof_path).unwrap();
        } else {
            let mut proofs: CloseProjectionProofs =
                serde_json::from_slice(&fs::read(&proof_path).unwrap()).unwrap();
            for snapshot in &mut proofs.snapshots {
                if proof_gap == "stale" {
                    snapshot.projection_hash = "stale".into();
                } else if let Some(events) = snapshot.events.get_mut(&fixture.done.work_item_id) {
                    if proof_gap == "omitted-update" {
                        events.retain(|id, _| id == &fixture.done.id);
                    } else {
                        events.remove(&fixture.done.id);
                    }
                }
            }
            fs::write(&proof_path, serde_json::to_vec(&proofs).unwrap()).unwrap();
        }
        let stored = load_workspace_work_items_from_path(&fixture.works)
            .unwrap()
            .unwrap();
        assert!(validate_exact_work_machine_local_close_events_read_only(
            &stored.work_items[0],
            &fixture.works,
            &fixture.closes,
        )
        .is_err());
        if proof_gap.starts_with("omitted") {
            assert!(
                !workspace_close_projection_needs_rebuild(&fixture.works, &fixture.closes).unwrap(),
                "explicit repair must preserve the automatic intake guard"
            );
        }
        let closes_before = fs::read(&fixture.closes).unwrap();
        let validated = std::cell::Cell::new(false);
        let guarded = std::cell::Cell::new(false);
        let (report, metadata, fingerprint) =
            crate::work_events_intake::repair_work_events_with_shared_loader(
                &fixture.works,
                &fixture.done.work_item_id,
                || Ok((fixture.sources.clone(), "complete sources")),
                Some(&fixture.closes),
                |candidate| {
                    assert!(candidate.work_items[0]
                        .events
                        .iter()
                        .any(|event| event == &fixture.done));
                    assert!(
                        candidate.work_items[0].events.len() > super::super::MAX_INLINE_WORK_EVENTS
                    );
                    validated.set(true);
                    Ok(())
                },
                || {
                    assert!(validated.get());
                    let lock = fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(fixture.works.with_extension("lock"))
                        .unwrap();
                    assert!(fs2::FileExt::try_lock_exclusive(&lock).is_err());
                    guarded.set(true);
                    Ok(())
                },
            )
            .unwrap();
        assert!(report.applied > 0);
        assert_eq!(metadata, "complete sources");
        assert_eq!(
            fingerprint,
            Some(crate::work_events_intake::content_fingerprint(
                std::str::from_utf8(&closes_before).unwrap()
            ))
        );
        assert!(guarded.get());
        let repaired = load_workspace_work_items_from_path(&fixture.works)
            .unwrap()
            .unwrap();
        assert_eq!(
            repaired.work_items[0].completed_at,
            Some(fixture.done.updated_at)
        );
        validate_exact_work_machine_local_close_events_read_only(
            &repaired.work_items[0],
            &fixture.works,
            &fixture.closes,
        )
        .unwrap();
        assert_eq!(fs::read(&fixture.closes).unwrap(), closes_before);
    }
}

#[test]
fn close_proof_repair_replays_active_projection_only_with_durable_done() {
    let _guard = lock_test_env();
    for has_durable_done in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let fixture = CloseProofRepairFixture::new(temp.path(), false);
        let stored = load_workspace_work_items_from_path(&fixture.works)
            .unwrap()
            .unwrap();
        let mut active = WorkItemsProjection::empty(stored.updated_at);
        for event in stored.work_items[0]
            .events
            .iter()
            .filter(|event| event.kind != WorkEventKind::Done)
        {
            active.apply_event(event.clone());
        }
        save_workspace_work_items_projection_to_path(&fixture.works, &active).unwrap();
        let mut sources = fixture.sources.clone();
        if !has_durable_done {
            fs::write(&fixture.closes, b"").unwrap();
            let mut derived_done = fixture.done.clone();
            derived_done.id = "shared-derived-done".into();
            derived_done.kind = WorkEventKind::Update;
            sources.push(crate::work_events_intake::SharedWorkEventsSource::new(
                serde_json::to_string(&derived_done).unwrap() + "\n",
                None,
            ));
        }
        let before = fixture.bytes();
        let result = crate::work_events_intake::repair_work_events_with_shared_loader(
            &fixture.works,
            &fixture.done.work_item_id,
            || Ok((sources, ())),
            Some(&fixture.closes),
            |candidate| {
                assert_eq!(
                    candidate.work_items[0].status_category,
                    WorkspaceStatusCategory::Done
                );
                Ok(())
            },
            || Ok(()),
        );
        if has_durable_done {
            result.expect("accepted durable Done repairs its stale Active projection");
            let repaired = load_workspace_work_items_from_path(&fixture.works)
                .unwrap()
                .unwrap();
            assert_eq!(
                repaired.work_items[0].completed_at,
                Some(fixture.done.updated_at)
            );
            validate_exact_work_machine_local_close_events_read_only(
                &repaired.work_items[0],
                &fixture.works,
                &fixture.closes,
            )
            .unwrap();
            assert_eq!(fs::read(&fixture.closes).ok(), before[2]);
        } else {
            let error = result.expect_err("derived status alone is not a durable Done close");
            assert!(
                error.to_string().contains("accepted durable Done"),
                "{error}"
            );
            assert_eq!(fixture.bytes(), before);
        }
    }
}

#[test]
fn close_proof_repair_refuses_divergent_terminal_authority_without_publication() {
    let _guard = lock_test_env();
    for field in ["operation", "authority", "generation", "recovery"] {
        let temp = tempfile::tempdir().unwrap();
        let fixture = CloseProofRepairFixture::new(temp.path(), false);
        let mut divergent = fixture.done.clone();
        match field {
            "operation" => divergent.source_operation = Some("foreign.close".into()),
            "authority" => divergent.authority_class = Some(WorkAuthorityClass::PrimaryAgent),
            "generation" => divergent.execution_generation = Some("foreign-generation".into()),
            "recovery" => {
                divergent.recovery = Some(WorkRecoveryLink {
                    terminal_event_id: "foreign-terminal".into(),
                    reason: "foreign recovery".into(),
                });
            }
            _ => unreachable!(),
        }
        append_workspace_work_events_to_path(&fixture.closes, &[divergent]).unwrap();
        let before = fixture.bytes();
        let error = crate::work_events_intake::repair_work_events_with_shared_loader(
            &fixture.works,
            &fixture.done.work_item_id,
            || Ok((fixture.sources.clone(), ())),
            Some(&fixture.closes),
            |_| panic!("contradictory close authority must not reach candidate validation"),
            || panic!("contradictory close authority must not reach publication"),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("not accepted by complete replay"),
            "{error}"
        );
        assert_eq!(fixture.bytes(), before, "{field}");
    }
}

#[test]
fn close_proof_repair_refuses_unaccepted_history_without_publication() {
    let _guard = lock_test_env();
    for invalid_history in ["rejected", "divergent", "discarded", "incomplete"] {
        let temp = tempfile::tempdir().unwrap();
        let fixture = CloseProofRepairFixture::new(temp.path(), false);
        let mut sources = fixture.sources.clone();
        if invalid_history == "incomplete" {
            sources.push(crate::work_events_intake::SharedWorkEventsSource::new(
                "{broken", None,
            ));
        } else {
            let mut invalid = fixture.done.clone();
            match invalid_history {
                "rejected" => invalid.id = "zz-rejected-close".into(),
                "divergent" => {
                    invalid.updated_at += time::Duration::seconds(1);
                }
                "discarded" => {
                    invalid.id = "discarded-close".into();
                    invalid.kind = WorkEventKind::Discard;
                    invalid.status_category = None;
                    invalid.updated_at -= time::Duration::seconds(1);
                }
                _ => unreachable!(),
            }
            append_workspace_work_events_to_path(&fixture.closes, &[invalid]).unwrap();
        }
        let before = fixture.bytes();
        let error = crate::work_events_intake::repair_work_events_with_shared_loader(
            &fixture.works,
            &fixture.done.work_item_id,
            || Ok((sources, ())),
            Some(&fixture.closes),
            |_| panic!("invalid rebuilt history must not reach caller validation"),
            || panic!("invalid rebuilt history must not reach publication"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("repair refused"), "{error}");
        assert_eq!(fixture.bytes(), before, "{invalid_history}");
    }
}

#[test]
fn close_proof_repair_preserves_state_on_guard_or_snapshot_refusal() {
    let _guard = lock_test_env();
    for rejection in ["candidate", "publication", "snapshot", "pending"] {
        let temp = tempfile::tempdir().unwrap();
        let fixture = CloseProofRepairFixture::new(temp.path(), false);
        let before = fixture.bytes();
        let guarded = std::cell::Cell::new(false);
        let error = crate::work_events_intake::repair_work_events_with_shared_loader(
            &fixture.works,
            &fixture.done.work_item_id,
            || {
                if rejection == "snapshot" {
                    let proof = workspace_close_projection_proofs_path(&fixture.works);
                    let mut changed = fs::read(&proof).unwrap();
                    changed.push(b'\n');
                    fs::write(proof, changed).unwrap();
                } else if rejection == "pending" {
                    fs::write(
                        pending_workspace_state_transaction_path_for_work_items(&fixture.works),
                        b"{pending",
                    )
                    .unwrap();
                }
                Ok((fixture.sources.clone(), ()))
            },
            Some(&fixture.closes),
            |_| {
                if rejection == "candidate" {
                    Err(GwtError::Other("candidate authority changed".into()))
                } else {
                    Ok(())
                }
            },
            || {
                guarded.set(true);
                Err(GwtError::Other("publication authority changed".into()))
            },
        )
        .unwrap_err();
        let mut expected = before;
        match rejection {
            "snapshot" => expected[1].as_mut().unwrap().push(b'\n'),
            "pending" => expected[3] = Some(b"{pending".to_vec()),
            _ => {}
        }
        assert_eq!(fixture.bytes(), expected, "{rejection}: {error}");
        assert_eq!(guarded.get(), rejection == "publication");
        assert!(!error.to_string().is_empty());
    }
}

#[test]
fn exact_close_projection_proof_refuses_missing_stale_and_unprojected_ids() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("works.json");
    let closes = temp.path().join("work-events-closed.jsonl");
    let now = UtcTimestamp::now();
    let done = WorkEvent::new(WorkEventKind::Done, "proof-work", now);
    let mut full = WorkItemsProjection::empty(now);
    let pause = WorkEvent::new(
        WorkEventKind::Pause,
        "proof-work",
        now - time::Duration::seconds(1),
    );
    full.apply_event(pause.clone());
    full.apply_event(done.clone());
    save_workspace_work_items_projection_to_path(&works, &full).unwrap();
    append_workspace_work_events_to_path(&closes, &[pause, done.clone()]).unwrap();
    let proof_path = workspace_close_projection_proofs_path(&works);
    fs::remove_file(&proof_path).unwrap();
    let inline_bytes = fs::read(&works).unwrap();
    assert!(!workspace_close_projection_needs_rebuild(&works, &closes).unwrap());
    assert_eq!(fs::read(&works).unwrap(), inline_bytes);
    assert!(!proof_path.exists(), "inspection must not create proof");
    assert!(!works.with_extension("lock").exists());
    for index in 1..=99 {
        full.apply_event(WorkEvent::new(
            WorkEventKind::Update,
            "proof-work",
            now + time::Duration::seconds(index),
        ));
    }
    save_workspace_work_items_projection_to_path(&works, &full).unwrap();
    let stored = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let item = &stored.work_items[0];
    validate_exact_work_machine_local_close_events_read_only(item, &works, &closes).unwrap();
    assert!(!workspace_close_projection_needs_rebuild(&works, &closes).unwrap());
    let valid = fs::read(&proof_path).unwrap();
    for replacement in [None, Some(b"{broken".as_slice())] {
        if let Some(bytes) = replacement {
            fs::write(&proof_path, bytes).unwrap();
        } else {
            fs::remove_file(&proof_path).unwrap();
        }
        let proof_before = fs::read(&proof_path).ok();
        assert!(workspace_close_projection_needs_rebuild(&works, &closes).unwrap());
        assert_eq!(fs::read(&proof_path).ok(), proof_before);
        let error = validate_exact_work_machine_local_close_events_read_only(item, &works, &closes)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("canonical complete Work event rebuild"),
            "{error}"
        );
        fs::write(&proof_path, &valid).unwrap();
    }
    #[cfg(unix)]
    {
        let redirected = temp.path().join("redirected-proof.json");
        fs::write(&redirected, &valid).unwrap();
        fs::remove_file(&proof_path).unwrap();
        std::os::unix::fs::symlink(&redirected, &proof_path).unwrap();
        assert!(workspace_close_projection_needs_rebuild(&works, &closes).is_err());
        assert!(
            validate_exact_work_machine_local_close_events_read_only(item, &works, &closes)
                .is_err()
        );
        assert_eq!(fs::read(&redirected).unwrap(), valid);
        fs::remove_file(&proof_path).unwrap();
        fs::write(&proof_path, &valid).unwrap();
    }
    // An old writer can change valid Works bytes without knowing about proof.
    let original = fs::read(&works).unwrap();
    let mut old_writer = stored.clone();
    old_writer.updated_at += time::Duration::seconds(1);
    fs::write(&works, serde_json::to_vec_pretty(&old_writer).unwrap()).unwrap();
    assert!(workspace_close_projection_needs_rebuild(&works, &closes).unwrap());
    assert!(validate_exact_work_machine_local_close_events_read_only(
        &old_writer.work_items[0],
        &works,
        &closes
    )
    .is_err());
    fs::write(&works, original).unwrap();
    // Neither an older timestamp nor a raw source copy authenticates a new ID.
    let mut unprojected = done.clone();
    unprojected.id = "never-accepted-old-close".into();
    unprojected.updated_at -= time::Duration::seconds(1);
    append_workspace_work_events_to_path(&closes, &[unprojected]).unwrap();
    assert!(
        !workspace_close_projection_needs_rebuild(&works, &closes).unwrap(),
        "a matching proof must not rebuild merely to accept an omitted ID"
    );
    assert!(
        validate_exact_work_machine_local_close_events_read_only(item, &works, &closes).is_err()
    );
}

#[test]
fn close_projection_publication_keeps_both_crash_sides_and_rebuild_replaces_acceptance() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("works.json");
    let closes = temp.path().join("work-events-closed.jsonl");
    let now = UtcTimestamp::now();
    let done = WorkEvent::new(WorkEventKind::Done, "pair-work", now);
    let mut initial = WorkItemsProjection::empty(now);
    initial.apply_event(done.clone());
    save_workspace_work_items_projection_to_path(&works, &initial).unwrap();
    append_workspace_work_events_to_path(&closes, std::slice::from_ref(&done)).unwrap();
    let old_bytes = fs::read(&works).unwrap();
    let snapshot = WorkItemsIntakeSnapshot::capture(&works, Some(&closes)).unwrap();
    let mut full = initial.clone();
    for index in 1..=99 {
        full.apply_event(WorkEvent::new(
            WorkEventKind::Update,
            "pair-work",
            now + time::Duration::seconds(index),
        ));
    }
    let prepared = snapshot.prepare(full.clone()).unwrap();
    // Publication stopped between the two atomic writes. Current proof stays
    // usable and the next exact projection also has its accepted identities.
    fs::write(
        workspace_close_projection_proofs_path(&works),
        &prepared.proofs,
    )
    .unwrap();
    let proofs = fs::read(workspace_close_projection_proofs_path(&works)).unwrap();
    assert!(
        matching_close_projection_snapshot(Some(&old_bytes), Some(&proofs))
            .unwrap()
            .is_some()
    );
    fs::write(&works, &prepared.projection).unwrap();
    let stored = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    validate_exact_work_machine_local_close_events_read_only(
        &stored.work_items[0],
        &works,
        &closes,
    )
    .unwrap();
    // Canonical complete rebuild can regenerate lost proof from accepted full
    // history, but must not inherit a previously accepted ID it now excludes.
    fs::remove_file(workspace_close_projection_proofs_path(&works)).unwrap();
    save_workspace_work_items_projection_after_rebuild(&works, &full).unwrap();
    validate_exact_work_machine_local_close_events_read_only(
        &stored.work_items[0],
        &works,
        &closes,
    )
    .unwrap();
    let mut rejected = done.clone();
    rejected.id = "replacement-accepted-close".into();
    full.work_items[0].events[0] = rejected;
    save_workspace_work_items_projection_after_rebuild(&works, &full).unwrap();
    let rebuilt = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert!(validate_exact_work_machine_local_close_events_read_only(
        &rebuilt.work_items[0],
        &works,
        &closes
    )
    .is_err());
    let sidecar: CloseProjectionProofs =
        serde_json::from_slice(&fs::read(workspace_close_projection_proofs_path(&works)).unwrap())
            .unwrap();
    assert!(sidecar.snapshots.len() <= 2);
}

#[test]
fn incremental_refold_does_not_certify_a_rejected_previous_close() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("works.json");
    let closes = temp.path().join("work-events-closed.jsonl");
    let now = UtcTimestamp::now();
    let mut projection = WorkItemsProjection::empty(now);
    let mut start = WorkEvent::new(WorkEventKind::Start, "target", now);
    start.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/target".into()),
        worktree_path: Some(temp.path().join("target")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    projection.apply_event(start.clone());
    let mut rejected = WorkEvent::new(
        WorkEventKind::Done,
        "target",
        now + time::Duration::seconds(20),
    );
    rejected.agent_session_id = Some("moved-session".into());
    rejected.execution_container = start.execution_container.clone();
    projection.apply_event(rejected.clone());
    let final_done = WorkEvent::new(
        WorkEventKind::Done,
        "target",
        now + time::Duration::seconds(30),
    );
    projection.apply_event(final_done.clone());
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    append_workspace_work_events_to_path(&closes, &[rejected.clone(), final_done]).unwrap();
    let mut earlier = WorkEvent::new(
        WorkEventKind::Start,
        "other",
        now + time::Duration::seconds(10),
    );
    earlier.agent_session_id = rejected.agent_session_id.clone();
    earlier.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/other".into()),
        worktree_path: Some(temp.path().join("other")),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    crate::work_events_intake::ingest_work_event_sources_with_local_path(
        &works,
        [crate::work_events_intake::SharedWorkEventsSource::new(
            serde_json::to_string(&earlier).unwrap(),
            None,
        )],
        Some(&closes),
    )
    .unwrap();
    let rebuilt = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let target = rebuilt
        .work_items
        .iter()
        .find(|item| item.id == "target")
        .unwrap();
    assert_eq!(target.status_category, WorkspaceStatusCategory::Done);
    assert!(target.events.iter().all(|event| event.id != rejected.id));
    assert!(
        validate_exact_work_machine_local_close_events_read_only(target, &works, &closes).is_err(),
        "an event rejected by the new fold must lose its old projection proof"
    );
    assert!(
        !workspace_close_projection_needs_rebuild(&works, &closes).unwrap(),
        "an intentionally rejected close must not cause repeated full rebuilds"
    );
}

#[test]
fn exact_close_done_confirmation_rejects_duplicate_assigned_rows_under_final_lock() {
    let _guard = lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedHome::set(home.path());
    let temp = tempfile::tempdir().unwrap();
    let fixture = t812_seed_session_bound_fixture(temp.path());
    let target = SessionBoundWorkspaceTerminalTarget {
        project_state_root: fixture.target.project_state_root.clone(),
        work_event_root: fixture.target.work_event_root.clone(),
        session_id: fixture.target.session_id.clone(),
        branch_identity: fixture.target.branch_identity.clone(),
        worktree_identity: fixture.target.worktree_identity.clone(),
        owner: fixture.target.owner.clone(),
        agent_id: fixture.target.agent_id.clone(),
    };
    emit_workspace_terminal_event_for_resolved_work_target(
        &target,
        WorkCloseKind::Done,
        UtcTimestamp::now(),
        |_, _| Ok(()),
    )
    .unwrap();
    let mut current = load_workspace_projection_from_path(&fixture.current_path)
        .unwrap()
        .unwrap();
    current.agents.push(current.agents[0].clone());
    fs::write(
        &fixture.current_path,
        serde_json::to_vec_pretty(&current).unwrap(),
    )
    .unwrap();
    let before = fixture.state_bytes();
    let proof_path = workspace_close_projection_proofs_path(&fixture.work_items_path);
    let proof_before = fs::read(&proof_path).unwrap();
    let called = std::cell::Cell::new(false);
    let result =
        with_exact_workspace_done_read_only(&target, T812_TARGET_WORK_ID, || called.set(true));
    assert!(
        result.is_err(),
        "duplicate Assigned rows must invalidate final locked authority"
    );
    assert!(!called.get());
    assert_eq!(fixture.state_bytes(), before);
    assert_eq!(fs::read(&proof_path).unwrap(), proof_before);
}

#[test]
fn exact_close_projection_proof_preserves_replay_and_rejects_divergent_ids() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("works.json");
    let closes = temp.path().join("work-events-closed.jsonl");
    let now = UtcTimestamp::now();
    let done = WorkEvent::new(WorkEventKind::Done, "duplicate-close-work", now);
    let mut projection = WorkItemsProjection::empty(now);
    projection.apply_event(done.clone());
    projection.apply_event(done.clone());
    append_workspace_work_events_to_path(&closes, &[done]).unwrap();
    save_workspace_work_items_projection_to_path(&works, &projection)
        .expect("byte-identical close replay remains valid before compaction");
    validate_exact_work_machine_local_close_events_read_only(
        &projection.work_items[0],
        &works,
        &closes,
    )
    .expect("identical inline copies are not divergent projection evidence");
    for index in 1..=99 {
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Update,
            "duplicate-close-work",
            now + time::Duration::seconds(index),
        ));
    }
    save_workspace_work_items_projection_to_path(&works, &projection)
        .expect("byte-identical close replay remains valid after compaction");
    let compacted = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    validate_exact_work_machine_local_close_events_read_only(
        &compacted.work_items[0],
        &works,
        &closes,
    )
    .expect("the compacted exact replay remains proven");
    let works_before = fs::read(&works).unwrap();
    let proof_path = workspace_close_projection_proofs_path(&works);
    let proof_before = fs::read(&proof_path).unwrap();
    let closes_before = fs::read(&closes).unwrap();
    projection.work_items[0].events[1].progress_summary = Some("conflicting close payload".into());
    let error = save_workspace_work_items_projection_to_path(&works, &projection).unwrap_err();
    assert!(
        error.to_string().contains("duplicate projected event IDs"),
        "{error}"
    );
    assert_eq!(fs::read(&works).unwrap(), works_before);
    assert_eq!(fs::read(&proof_path).unwrap(), proof_before);
    assert_eq!(fs::read(&closes).unwrap(), closes_before);
}

/// Issue #8111 AC-1: the routes that contain Work projection I/O attribute
/// their time to lock wait, load, save and transaction markers.
#[test]
fn issue_8111_projection_io_is_attributed_to_phases() {
    use super::io_profile::{ProjectionIoPhase, ProjectionIoProfileScope};

    let temp = tempfile::tempdir().expect("tempdir");
    let works = temp.path().join("project-state/works.json");
    let at = "2026-12-04T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(at);
    projection.apply_event(sample_work_event("work-1", at));

    let scope = ProjectionIoProfileScope::start();
    save_workspace_work_items_projection_to_path(&works, &projection).expect("save works.json");
    load_workspace_work_items_from_path(&works)
        .expect("load works.json")
        .expect("items");
    let totals = scope.finish();
    // The save re-reads the previous file; that read belongs to the save.
    assert_eq!(totals.get(ProjectionIoPhase::Save).count, 1);
    assert_eq!(totals.get(ProjectionIoPhase::Load).count, 1);

    let scope = ProjectionIoProfileScope::start();
    update_workspace_projection_with_journal_paths(
        &temp.path().join("project-state/current.json"),
        &temp.path().join("project-state/journal.jsonl"),
        &temp.path().join("repo"),
        WorkspaceProjectionUpdate {
            title: Some("Attribute projection I/O".to_string()),
            status_category: Some(WorkspaceStatusCategory::Active),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-1".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
        },
    )
    .expect("update workspace projection");
    let totals = scope.finish();
    // This transaction carries no Work items, so it publishes none.
    for phase in [ProjectionIoPhase::LockWait, ProjectionIoPhase::Marker] {
        assert!(
            totals.get(phase).count >= 1,
            "{} was not attributed: {totals:?}",
            phase.name()
        );
    }
}

/// Issue #8111 AC-2: one save decodes the projection it replaces once and
/// materializes only the proof snapshot that authenticates it. Both files
/// grow with the Work history, so every extra decode is paid on each update.
#[test]
fn issue_8111_save_decodes_the_replaced_publication_once() {
    let temp = tempfile::tempdir().expect("tempdir");
    let works = temp.path().join("project-state/works.json");
    let at = "2026-12-05T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(at);
    // Three publications leave the proof file with its two snapshots.
    for id in ["work-1", "work-2", "work-3"] {
        projection.apply_event(sample_work_event(id, at));
        save_workspace_work_items_projection_to_path(&works, &projection).expect("save");
    }

    projection.apply_event(sample_work_event("work-4", at));
    PUBLICATION_DECODE_COUNTS.with(|counts| counts.set((0, 0)));
    save_workspace_work_items_projection_to_path(&works, &projection).expect("save");
    let (projections, snapshots) = PUBLICATION_DECODE_COUNTS.with(std::cell::Cell::get);

    assert_eq!(projections, 1, "replaced projection decodes");
    assert_eq!(snapshots, 1, "materialized proof snapshots");
    let proofs = fs::read(workspace_close_projection_proofs_path(&works)).unwrap();
    assert!(
        matching_close_projection_snapshot(Some(&fs::read(&works).unwrap()), Some(&proofs))
            .expect("proof")
            .is_some(),
        "the published projection keeps its proof"
    );
}

/// Issue #8111 (SPEC #2359 FR-8111): a Work whose Update closes are all in the
/// machine-local close stream and partly compacted out of the inline history.
/// Returns the projection path, the close stream and the next free second.
fn issue_8111_compacted_close_fixture(root: &Path) -> (PathBuf, PathBuf, i64) {
    let works = root.join("works.json");
    let closes = root.join("work-events-closed.jsonl");
    let mut projection = WorkItemsProjection::empty(issue_8111_at(0));
    projection.apply_event(sample_work_event("w", issue_8111_at(0)));
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let mut second = 1;
    // The first publication compacts; the second one inherits what it dropped.
    for batch in [60, 1] {
        issue_8111_publish_updates(&works, &closes, &mut second, batch);
    }
    (works, closes, second)
}

fn issue_8111_at(second: i64) -> UtcTimestamp {
    UtcTimestamp::from_unix_seconds(1_800_000_000 + second).unwrap()
}

fn issue_8111_publish_updates(works: &Path, closes: &Path, second: &mut i64, count: usize) {
    let mut projection = load_workspace_work_items_from_path(works).unwrap().unwrap();
    for _ in 0..count {
        let event = WorkEvent::new(WorkEventKind::Update, "w", issue_8111_at(*second));
        *second += 1;
        append_workspace_work_events_to_path(closes, std::slice::from_ref(&event)).unwrap();
        projection.apply_event(event);
    }
    save_workspace_work_items_projection_to_path(works, &projection).unwrap();
}

fn issue_8111_confirm(works: &Path, closes: &Path) -> Result<()> {
    let stored = load_workspace_work_items_from_path(works).unwrap().unwrap();
    validate_exact_work_machine_local_close_events_read_only(&stored.work_items[0], works, closes)
}

/// The root-proof identities of Work `w` in the snapshot of the published
/// projection, without the base binding.
fn issue_8111_root_identities(works: &Path) -> BTreeSet<String> {
    let proofs = fs::read(workspace_close_projection_proofs_path(works)).unwrap();
    matching_close_projection_snapshot(Some(&fs::read(works).unwrap()), Some(&proofs))
        .unwrap()
        .expect("snapshot of the published projection")
        .events
        .remove("w")
        .unwrap_or_default()
        .into_keys()
        .filter(|id| id != CLOSE_PROOF_BASE_BINDING)
        .collect()
}

fn issue_8111_base_identities(works: &Path) -> BTreeSet<String> {
    fs::read_to_string(workspace_close_proof_base_path(works, "w"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<(String, String)>(line).unwrap().0)
        .collect()
}

struct Issue8111RootProofMode;

impl Issue8111RootProofMode {
    fn pruned() -> Self {
        ROOT_PROOF_RETAINS_BASE_IDENTITIES_OVERRIDE.with(|mode| mode.set(Some(false)));
        Self
    }

    /// A stage 1 binary: it writes the base store and keeps every base
    /// identity in the root proof.
    fn retaining() -> Self {
        ROOT_PROOF_RETAINS_BASE_IDENTITIES_OVERRIDE.with(|mode| mode.set(Some(true)));
        Self
    }
}

impl Drop for Issue8111RootProofMode {
    fn drop(&mut self) {
        ROOT_PROOF_RETAINS_BASE_IDENTITIES_OVERRIDE.with(|mode| mode.set(None));
    }
}

/// What a binary that predates the base store leaves behind: the version 1
/// root proof with every inherited identity, no binding and no base store.
fn issue_8111_strip_base_store(works: &Path) {
    fs::remove_dir_all(works.with_extension("close-proofs.base")).unwrap();
    let proofs_path = workspace_close_projection_proofs_path(works);
    let mut proofs: serde_json::Value =
        serde_json::from_slice(&fs::read(&proofs_path).unwrap()).unwrap();
    for snapshot in proofs["snapshots"].as_array_mut().unwrap() {
        snapshot["events"]["w"]
            .as_object_mut()
            .unwrap()
            .remove(CLOSE_PROOF_BASE_BINDING);
    }
    fs::write(&proofs_path, serde_json::to_vec_pretty(&proofs).unwrap()).unwrap();
}

/// FR-8111-5: a stage 1 binary migrates a state that only has the version 1
/// root proof, and the root proof keeps confirming on its own.
#[test]
fn issue_8111_root_proof_only_state_migrates_into_the_base_store() {
    let temp = tempfile::tempdir().unwrap();
    let mode = Issue8111RootProofMode::retaining();
    let (works, closes, mut second) = issue_8111_compacted_close_fixture(temp.path());
    issue_8111_strip_base_store(&works);
    let inherited_before = issue_8111_root_identities(&works);

    issue_8111_publish_updates(&works, &closes, &mut second, 1);
    drop(mode);

    let base = issue_8111_base_identities(&works);
    assert!(
        !base.is_empty(),
        "inherited identities reach the base store"
    );
    let root = issue_8111_root_identities(&works);
    assert!(
        base.is_subset(&root),
        "stage 1 keeps them in the root proof"
    );
    assert!(base.is_subset(&inherited_before));
    issue_8111_confirm(&works, &closes).expect("confirm with the base store");
    fs::remove_dir_all(works.with_extension("close-proofs.base")).unwrap();
    issue_8111_confirm(&works, &closes).expect("confirm from the root proof alone");
}

/// FR-8111-6 (stage 2): the shipped writer reads a root-proof-only state and a
/// state a stage 1 binary wrote, moves the inherited identities out of the
/// root proof, and what it leaves is rejected by a reader that has no base
/// store (a binary below the supported-version floor reads the root proof
/// alone).
#[test]
fn issue_8111_shipped_writer_prunes_older_states_and_the_root_proof_alone_rejects() {
    for stage_1_state in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mode = Issue8111RootProofMode::retaining();
        let (works, closes, mut second) = issue_8111_compacted_close_fixture(temp.path());
        issue_8111_strip_base_store(&works);
        if stage_1_state {
            issue_8111_publish_updates(&works, &closes, &mut second, 1);
        }
        drop(mode);
        let inherited_before = issue_8111_root_identities(&works);

        issue_8111_publish_updates(&works, &closes, &mut second, 1);

        let base = issue_8111_base_identities(&works);
        let root = issue_8111_root_identities(&works);
        assert!(!base.is_empty(), "stage 1 state: {stage_1_state}");
        assert!(base.is_subset(&inherited_before));
        assert!(
            root.is_disjoint(&base),
            "the root proof no longer lists base identities (stage 1 state: {stage_1_state})"
        );
        issue_8111_confirm(&works, &closes).expect("confirm through the base store");

        fs::remove_dir_all(works.with_extension("close-proofs.base")).unwrap();
        let error = issue_8111_confirm(&works, &closes).expect_err("root proof alone");
        assert!(
            error
                .to_string()
                .contains("unprojected machine-local close event"),
            "{error}"
        );
    }
}

/// FR-8111-6: once the root proof stops listing base identities, confirmation
/// comes from the bound base store and fails closed without it.
#[test]
fn issue_8111_pruned_root_proof_confirms_through_the_bound_base_store() {
    let temp = tempfile::tempdir().unwrap();
    let (works, closes, mut second) = issue_8111_compacted_close_fixture(temp.path());
    let mode = Issue8111RootProofMode::pruned();
    for _ in 0..3 {
        issue_8111_publish_updates(&works, &closes, &mut second, 1);
    }
    drop(mode);

    let base = issue_8111_base_identities(&works);
    let root = issue_8111_root_identities(&works);
    assert!(
        base.len() >= 12,
        "compacted identities are in the base store"
    );
    assert!(
        root.is_disjoint(&base),
        "the root proof no longer lists base identities"
    );
    assert!(
        root.len() <= MAX_INLINE_WORK_EVENTS + 1,
        "the root proof is bounded by the inline history: {}",
        root.len()
    );
    issue_8111_confirm(&works, &closes).expect("confirm through the base store");

    // A retaining writer after a pruned one keeps the binding pruned: the
    // root proof cannot claim identities it no longer lists.
    let mode = Issue8111RootProofMode::retaining();
    for _ in 0..2 {
        issue_8111_publish_updates(&works, &closes, &mut second, 1);
    }
    drop(mode);
    issue_8111_confirm(&works, &closes).expect("confirm after a retaining publication");
    assert!(issue_8111_root_identities(&works).is_disjoint(&issue_8111_base_identities(&works)));
    let mode = Issue8111RootProofMode::pruned();
    issue_8111_publish_updates(&works, &closes, &mut second, 1);
    drop(mode);
    issue_8111_confirm(&works, &closes).expect("confirm after pruning again");

    fs::remove_dir_all(works.with_extension("close-proofs.base")).unwrap();
    let error = issue_8111_confirm(&works, &closes).expect_err("no base store, no proof");
    assert!(
        error.to_string().contains("close projection proof"),
        "{error}"
    );
}

/// FR-8111-2/5: a binary that predates the base store adds inherited
/// identities to the root proof only; the next publication promotes them.
#[test]
fn issue_8111_identities_added_by_an_older_writer_are_promoted() {
    let temp = tempfile::tempdir().unwrap();
    let (works, closes, mut second) = issue_8111_compacted_close_fixture(temp.path());
    let proofs_path = workspace_close_projection_proofs_path(&works);
    let mut proofs: serde_json::Value =
        serde_json::from_slice(&fs::read(&proofs_path).unwrap()).unwrap();
    for snapshot in proofs["snapshots"].as_array_mut().unwrap() {
        snapshot["events"]["w"]
            .as_object_mut()
            .unwrap()
            .insert("older-writer".to_string(), "d".repeat(64).into());
    }
    fs::write(&proofs_path, serde_json::to_vec_pretty(&proofs).unwrap()).unwrap();
    assert!(!issue_8111_base_identities(&works).contains("older-writer"));

    issue_8111_publish_updates(&works, &closes, &mut second, 1);

    assert!(issue_8111_base_identities(&works).contains("older-writer"));
    issue_8111_confirm(&works, &closes).expect("confirm");
}

/// FR-8111-3: a complete-source rebuild publishes no binding, so a base store
/// left on disk cannot keep vouching for a close the rebuild excludes.
#[test]
fn issue_8111_rebuild_unbinds_the_base_store() {
    let temp = tempfile::tempdir().unwrap();
    let (works, closes, mut second) = issue_8111_compacted_close_fixture(temp.path());
    let mode = Issue8111RootProofMode::pruned();
    issue_8111_publish_updates(&works, &closes, &mut second, 1);
    drop(mode);
    issue_8111_confirm(&works, &closes).expect("confirm before the rebuild");
    assert!(!issue_8111_base_identities(&works).is_empty());

    let rebuilt = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    save_workspace_work_items_projection_after_rebuild(&works, &rebuilt).unwrap();

    assert!(!issue_8111_base_identities(&works).is_empty());
    issue_8111_confirm(&works, &closes).expect_err("the rebuild replaced acceptance");
}

/// FR-8111-2/7: a prepared publication that never replaces `works.json`
/// promotes nothing, and the published projection stays confirmable.
#[test]
fn issue_8111_unpublished_identities_are_not_promoted() {
    let temp = tempfile::tempdir().unwrap();
    let (works, closes, second) = issue_8111_compacted_close_fixture(temp.path());
    let base_before = fs::read(workspace_close_proof_base_path(&works, "w")).unwrap();
    let snapshot = WorkItemsIntakeSnapshot::capture(&works, Some(&closes)).unwrap();
    let mut next = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    let unpublished = WorkEvent::new(WorkEventKind::Update, "w", issue_8111_at(second));
    let unpublished_id = unpublished.id.clone();
    next.apply_event(unpublished);

    let prepared = snapshot.prepare(next).unwrap();

    assert_eq!(
        fs::read(workspace_close_proof_base_path(&works, "w")).unwrap(),
        base_before,
        "preparing writes no base identity"
    );
    // The publication stops after the root proof, before `works.json`.
    for append in &prepared.base_appends {
        append_close_proof_base(append).unwrap();
    }
    assert!(
        !issue_8111_base_identities(&works).contains(&unpublished_id),
        "the unpublished identity stays out of the base store"
    );
    fs::write(
        workspace_close_projection_proofs_path(&works),
        &prepared.proofs,
    )
    .unwrap();
    issue_8111_confirm(&works, &closes).expect("the published projection stays confirmable");
}

/// FR-8111-3: a compacted close that returned to the inline history and was
/// then dropped by a later fold is refused, as the root proof alone refuses
/// it, even though the base store still lists it.
#[test]
fn issue_8111_base_store_does_not_vouch_for_a_rejected_replayed_close() {
    let temp = tempfile::tempdir().unwrap();
    // A stage 1 binary wrote the state: the root proof still lists the close.
    let mode = Issue8111RootProofMode::retaining();
    let (works, closes, _) = issue_8111_compacted_close_fixture(temp.path());
    let base = issue_8111_base_identities(&works);
    let compacted = read_machine_local_workspace_work_events_from_path_read_only(&closes)
        .unwrap()
        .into_iter()
        .find(|event| base.contains(&event.id))
        .expect("a compacted close");
    let only_compacted = temp.path().join("only").join("work-events-closed.jsonl");
    fs::create_dir_all(only_compacted.parent().unwrap()).unwrap();
    append_workspace_work_events_to_path(&only_compacted, std::slice::from_ref(&compacted))
        .unwrap();
    let publish = |edit: &dyn Fn(&mut Vec<WorkEvent>)| {
        let mut projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        edit(&mut projection.work_items[0].events);
        save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    };
    // Leave room in the inline window, then replay the compacted close.
    publish(&|events| drop(events.drain(..events.len() - 10)));
    drop(mode);
    publish(&|events| events.push(compacted.clone()));
    issue_8111_confirm(&works, &only_compacted).expect("the replayed close is projected");

    publish(&|events| events.retain(|event| event.id != compacted.id));

    assert!(issue_8111_base_identities(&works).contains(&compacted.id));
    issue_8111_confirm(&works, &only_compacted).expect_err("the fold dropped the close");
}

/// An event identity equal to the binding key keeps its Work in the root proof
/// only: the binding never replaces the digest of an accepted close.
#[test]
fn issue_8111_event_identity_equal_to_the_binding_key_stays_confirmable() {
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("works.json");
    let closes = temp.path().join("work-events-closed.jsonl");
    let mut projection = WorkItemsProjection::empty(issue_8111_at(0));
    projection.apply_event(sample_work_event("w", issue_8111_at(0)));
    let mut colliding = WorkEvent::new(WorkEventKind::Update, "w", issue_8111_at(1));
    colliding.id = CLOSE_PROOF_BASE_BINDING.to_string();
    append_workspace_work_events_to_path(&closes, std::slice::from_ref(&colliding)).unwrap();
    projection.apply_event(colliding);
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    let mut second = 2;

    for batch in [60, 1, 1] {
        issue_8111_publish_updates(&works, &closes, &mut second, batch);
    }

    issue_8111_confirm(&works, &closes).expect("every accepted close stays confirmable");
}

#[test]
fn watcher_admission_reuses_only_valid_work_bytes_and_checks_detachments() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("works.json");
    let valid = br#"{"updated_at":"2026-11-30T00:00:00Z","work_items":[]}"#;
    fs::write(&path, valid).unwrap();
    let accepted = Mutex::new(None);
    validate_watcher_work_items_from_path(&path, &accepted).unwrap();
    {
        let _observer = ScopedWorkItemsDecodeObserver::set(|| panic!("unchanged Works re-decoded"));
        validate_watcher_work_items_from_path(&path, &accepted).unwrap();
        fs::write(container_detachments_path(&path), "{").unwrap();
        assert!(validate_watcher_work_items_from_path(&path, &accepted).is_err());
    }
    fs::remove_file(container_detachments_path(&path)).unwrap();
    let mut corrupt = valid.to_vec();
    corrupt[0] = b'?';
    fs::write(&path, corrupt).unwrap();
    assert!(validate_watcher_work_items_from_path(&path, &accepted).is_err());
}

/// Issue #8121: the hash-only proof check must answer exactly as the full
/// lookup does wherever that lookup can decode the proof.
#[test]
fn hash_only_close_proof_check_agrees_with_the_full_lookup() {
    let works = b"{\"works\":1}".as_slice();
    let hash = close_projection_hash(works);
    let snapshot = |hash: &str| {
        serde_json::json!({
            "projection_hash": hash,
            "events": { "work-1": { "event-1": "digest" } },
        })
    };
    let proofs = |version: u32, hashes: &[&str]| {
        serde_json::to_vec(&serde_json::json!({
            "version": version,
            "snapshots": hashes.iter().map(|hash| snapshot(hash)).collect::<Vec<_>>(),
        }))
        .unwrap()
    };
    for (label, bytes) in [
        ("current", proofs(1, &[&hash])),
        ("current and previous", proofs(1, &["other", &hash])),
        ("stale", proofs(1, &["other"])),
        ("empty", proofs(1, &[])),
        ("ambiguous", proofs(1, &[&hash, &hash])),
        ("too many", proofs(1, &["a", "b", &hash])),
        ("unsupported version", proofs(2, &[&hash])),
        ("malformed", b"{broken".to_vec()),
        (
            "unknown field",
            br#"{"version":1,"snapshots":[],"extra":0}"#.to_vec(),
        ),
    ] {
        let full = matching_close_projection_snapshot(Some(works), Some(&bytes))
            .ok()
            .flatten()
            .is_some();
        assert_eq!(
            has_matching_close_projection_snapshot(Some(works), Some(&bytes)),
            full,
            "{label}"
        );
    }
    assert!(has_matching_close_projection_snapshot(
        Some(works),
        Some(&proofs(1, &[&hash]))
    ));
    assert!(!has_matching_close_projection_snapshot(
        None,
        Some(&proofs(1, &[&hash]))
    ));
    assert!(!has_matching_close_projection_snapshot(Some(works), None));
}

/// Issue #8121 on top of #8111: a lifecycle event older than the compaction
/// boundary stays a recovery candidate forever. Once its identity moves from
/// the root proof into the Work's base store, recovery must still find it
/// proven instead of folding the local history again on every save.
#[test]
fn close_recovery_trusts_identities_promoted_to_the_base_store() {
    let _guard = lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let works = temp.path().join("project-state/works.json");
    let ledger = temp.path().join("project-state/work-events-closed.jsonl");
    let at = "2026-10-12T00:00:00Z".parse::<UtcTimestamp>().unwrap();
    let mut projection = WorkItemsProjection::empty(at);
    let mut local = Vec::new();
    for index in 0..(MAX_INLINE_WORK_EVENTS as i64 * 2) {
        let mut event = WorkEvent::new(
            match index % 10 {
                0 => WorkEventKind::Pause,
                1 => WorkEventKind::Resume,
                _ => WorkEventKind::Update,
            },
            "compacted-work",
            at + time::Duration::seconds(index),
        );
        event.id = format!("local-{index}");
        projection.apply_event(event.clone());
        local.push(event);
    }
    save_workspace_work_items_projection_to_path(&works, &projection).unwrap();
    append_workspace_work_events_to_path(&ledger, &local).unwrap();
    let refolds = || {
        let mut loaded = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert!(loaded.work_items[0].events_compacted_through().is_some());
        recover_unprojected_workspace_work_events_locked(&mut loaded, &works, &ledger).unwrap()
    };
    assert!(!refolds(), "the first publication proves the folded pauses");
    for round in 0..3 {
        let loaded = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        save_workspace_work_items_projection_to_path(&works, &loaded).unwrap();
        assert!(!refolds(), "publication {round} keeps them proven");
    }
    let base = workspace_close_proof_base_path(&works, "compacted-work");
    assert!(
        fs::metadata(&base).is_ok_and(|metadata| metadata.len() > 0),
        "the folded identities moved into the base store"
    );
    let root = fs::read_to_string(workspace_close_projection_proofs_path(&works)).unwrap();
    assert!(
        !root.contains("local-0"),
        "the root proof no longer lists a promoted identity"
    );
}

/// Issue #8121: publishing a close decodes only the close-log rows that can
/// name its event once an earlier pass has decoded the others strictly.
#[test]
fn close_log_id_lookup_decodes_only_candidate_rows_of_the_validated_prefix() {
    let at = UtcTimestamp::now();
    let event = |id: &str| {
        let mut event = WorkEvent::new(WorkEventKind::Done, "work-1", at);
        event.id = id.to_string();
        event
    };
    let row = |event: &WorkEvent| format!("{}\n", serde_json::to_string(event).unwrap());
    let wanted = event("event/wanted");
    let other = event("event-other");
    // Stands in for a row that the strict decoder would have to read in full.
    let unread = "{\"id\":\"event-unread\",\"unknown_field\":true}\n";
    // A foreign writer may spell the same id through an escape.
    let escaped = row(&wanted).replace("event/wanted", "event\\/\\u0077anted");
    assert_ne!(escaped, row(&wanted));

    let prefix = format!("{}{unread}{}{escaped}", row(&other), row(&wanted));
    let content = format!("{prefix}{}{}", row(&other), row(&wanted));
    let lookup = |content: &str, validated: usize| {
        machine_local_close_events_with_ids(content.as_bytes(), validated, &["event/wanted"])
    };

    assert_eq!(
        lookup(&content, prefix.len()).unwrap(),
        vec![wanted.clone(), wanted.clone(), wanted.clone()],
        "plain and escaped spellings in the prefix, then the later row, in log order"
    );
    assert!(
        lookup(&content, 0).is_err(),
        "without a validated prefix every row is decoded strictly"
    );
    assert!(
        lookup(&content, prefix.len() - 1).is_err(),
        "a prefix that does not end a row validates nothing"
    );
    let later = format!("{}{unread}", row(&wanted));
    assert!(
        lookup(&later, row(&wanted).len()).is_err(),
        "rows after the validated prefix are decoded strictly"
    );
    assert_eq!(lookup("", 0).unwrap(), Vec::new());
}
