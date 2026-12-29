use super::*;

/// Chooses on this thread whether Work updates may go to the overlay.
struct ScopedOverlayWrites(Option<bool>);

impl ScopedOverlayWrites {
    fn set(enabled: bool) -> Self {
        Self(OVERLAY_WRITES_OVERRIDE.with(|slot| slot.replace(Some(enabled))))
    }
}

impl Drop for ScopedOverlayWrites {
    fn drop(&mut self) {
        OVERLAY_WRITES_OVERRIDE.with(|slot| slot.set(self.0));
    }
}

/// Lets this thread keep the Works it decoded, as a one-shot command does.
struct ScopedSharedReads;

impl ScopedSharedReads {
    fn set() -> Self {
        SHARED_READS_OVERRIDE.with(|reads| reads.set(true));
        Self
    }
}

impl Drop for ScopedSharedReads {
    fn drop(&mut self) {
        SHARED_READS_OVERRIDE.with(|reads| reads.set(false));
    }
}

fn at(second: i64) -> UtcTimestamp {
    UtcTimestamp::from_unix_seconds(1_800_000_000 + second).unwrap()
}

fn event(kind: WorkEventKind, work: &str, serial: i64) -> WorkEvent {
    let mut event = WorkEvent::new(kind, work, at(serial));
    event.id = format!("event-{serial:04}");
    event.title = Some(format!("Work {work}"));
    event.progress_summary = Some(format!("step {serial}"));
    event
}

struct Store {
    _temp: tempfile::TempDir,
    works: PathBuf,
    closes: PathBuf,
}

impl Store {
    /// Two Works, published once as a whole file.
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = Self {
            works: temp.path().join("project-state/works.json"),
            closes: temp.path().join("project-state/work-events-closed.jsonl"),
            _temp: temp,
        };
        let mut projection = WorkItemsProjection::empty(at(0));
        projection.apply_event(event(WorkEventKind::Start, "w", 0));
        projection.apply_event(event(WorkEventKind::Start, "x", 1));
        let _mode = ScopedOverlayWrites::set(false);
        save_workspace_work_items_projection_to_path(&store.works, &projection).unwrap();
        store
    }

    /// One Work update: load, fold the events, publish.
    fn publish(&self, events: &[WorkEvent], overlay: bool) {
        let _mode = ScopedOverlayWrites::set(overlay);
        let mut projection = load_workspace_work_items_from_path(&self.works)
            .unwrap()
            .unwrap();
        for event in events {
            append_workspace_work_events_to_path(&self.closes, std::slice::from_ref(event))
                .unwrap();
            projection.apply_event(event.clone());
        }
        save_workspace_work_items_projection_to_path(&self.works, &projection).unwrap();
    }

    fn load(&self, overlay: bool) -> WorkItemsProjection {
        let _mode = ScopedOverlayWrites::set(overlay);
        load_workspace_work_items_from_path(&self.works)
            .unwrap()
            .unwrap()
    }

    fn overlay(&self) -> Option<Vec<u8>> {
        read_overlay_bytes(&self.works).unwrap()
    }

    /// Every close in the machine-local stream is projected or proven, for
    /// each Work, and nothing asks for the history to be folded again.
    fn assert_closes_are_proven(&self, overlay: bool) {
        let _mode = ScopedOverlayWrites::set(overlay);
        let mut projection = load_workspace_work_items_from_path(&self.works)
            .unwrap()
            .unwrap();
        for item in &projection.work_items {
            validate_exact_work_machine_local_close_events_read_only(
                item,
                &self.works,
                &self.closes,
            )
            .unwrap_or_else(|error| panic!("Work {}: {error}", item.id));
        }
        assert!(
            !recover_unprojected_workspace_work_events_locked(
                &mut projection,
                &self.works,
                &self.closes,
            )
            .unwrap(),
            "no close is left to recover"
        );
    }

    fn published_proof(&self) -> ProjectedCloseEvents {
        let proofs = fs::read(workspace_close_projection_proofs_path(&self.works)).unwrap();
        close_projection_snapshot_for_hash(
            &close_projection_hash(&fs::read(&self.works).unwrap()),
            &proofs,
        )
        .unwrap()
        .expect("the published Works keep their proof")
        .events
    }

    fn base_stores(&self) -> BTreeMap<String, Vec<u8>> {
        let directory = self.works.with_extension("close-proofs.base");
        let Ok(entries) = fs::read_dir(directory) else {
            return BTreeMap::new();
        };
        entries
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    }
}

/// The updates of a busy Work: one publication that compacts its history,
/// then single updates that each push one more event out of it, with another
/// Work updated in between.
fn busy_work_updates() -> Vec<Vec<WorkEvent>> {
    let mut updates = vec![(10..70)
        .map(|serial| event(WorkEventKind::Update, "w", serial))
        .collect::<Vec<_>>()];
    for serial in 70..90 {
        let work = if serial % 5 == 0 { "x" } else { "w" };
        updates.push(vec![event(WorkEventKind::Update, work, serial)]);
    }
    updates.push(vec![event(WorkEventKind::Pause, "w", 90)]);
    updates.push(vec![event(WorkEventKind::Resume, "w", 91)]);
    updates.push(vec![event(WorkEventKind::Update, "w", 92)]);
    updates
}

/// Issue #8121: a Work update appended to the overlay leaves the same Works,
/// the same accepted closes and — once a whole-file publication folds it —
/// byte for byte the same files as publishing the whole file every time.
#[test]
fn overlay_updates_publish_the_same_works_and_close_proof_as_whole_file_updates() {
    let whole = Store::new();
    let appended = Store::new();
    let base = fs::read(&appended.works).unwrap();
    let base_proof = fs::read(workspace_close_projection_proofs_path(&appended.works)).unwrap();

    for update in busy_work_updates() {
        whole.publish(&update, false);
        appended.publish(&update, true);

        assert_eq!(
            fs::read(&appended.works).unwrap(),
            base,
            "an appended update does not rewrite works.json"
        );
        assert_eq!(
            fs::read(workspace_close_projection_proofs_path(&appended.works)).unwrap(),
            base_proof,
            "an appended update does not rewrite the close proof"
        );
        let expected = whole.load(false);
        assert_eq!(
            appended.load(true),
            expected,
            "the host's shared projection"
        );
        assert_eq!(
            appended.load(false),
            expected,
            "a process that decodes the files itself"
        );
        whole.assert_closes_are_proven(false);
        appended.assert_closes_are_proven(true);
        appended.assert_closes_are_proven(false);
    }
    assert!(
        appended.overlay().is_some_and(|bytes| !bytes.is_empty()),
        "the updates were appended"
    );

    // A process that does not append publishes the whole file and folds.
    let last = [event(WorkEventKind::Update, "w", 99)];
    whole.publish(&last, false);
    appended.publish(&last, false);

    assert_eq!(
        appended.overlay(),
        None,
        "the publication discards the overlay"
    );
    assert_eq!(
        fs::read(&appended.works).unwrap(),
        fs::read(&whole.works).unwrap()
    );
    assert_eq!(appended.published_proof(), whole.published_proof());
    assert_eq!(appended.base_stores(), whole.base_stores());
    whole.assert_closes_are_proven(false);
    appended.assert_closes_are_proven(false);
}

/// Issue #8121: a record names the bytes it extends, so one that outlives the
/// publication that folded it is never applied again, and an append that
/// never finished is not part of the state.
#[test]
fn overlay_ignores_records_of_replaced_works_and_unfinished_appends() {
    let store = Store::new();
    store.publish(&[event(WorkEventKind::Update, "w", 10)], true);
    let stale = store.overlay().expect("overlay");
    store.publish(&[event(WorkEventKind::Update, "w", 11)], false);
    assert_eq!(store.overlay(), None);
    let published = store.load(false);

    // The process died between the publication and the discard.
    fs::write(overlay_path(&store.works), &stale).unwrap();
    assert_eq!(store.load(false), published);
    assert_eq!(store.load(true), published);

    store.publish(&[event(WorkEventKind::Update, "x", 12)], true);
    let appended = store.load(true);
    assert_ne!(appended, published);
    assert_eq!(store.load(false), appended);

    // The process died halfway through an append.
    let _mode = ScopedOverlayWrites::set(true);
    let fingerprint = workspace_state_file_fingerprint(&store.works).unwrap();
    let mut torn = store.overlay().unwrap();
    torn.extend_from_slice(b"{\"version\":1,\"base\":\"");
    fs::write(overlay_path(&store.works), &torn).unwrap();
    assert_eq!(
        workspace_state_file_fingerprint(&store.works).unwrap(),
        fingerprint,
        "an unfinished append is not a concurrent update"
    );
    assert_eq!(store.load(true), appended);
    assert_eq!(store.load(false), appended);

    store.publish(&[event(WorkEventKind::Update, "x", 13)], true);
    assert_ne!(
        workspace_state_file_fingerprint(&store.works).unwrap(),
        fingerprint
    );
    let repaired = store.overlay().unwrap();
    assert!(repaired.ends_with(b"\n"));
    assert_eq!(store.load(false), store.load(true));
    let loaded = store.load(true);
    let updated = loaded
        .work_items
        .iter()
        .find(|item| item.id == "x")
        .unwrap();
    assert_eq!(updated.events.last().unwrap().id, "event-0013");
    store.assert_closes_are_proven(true);
}

/// Issue #8121: a host's transaction neither rewrites `works.json` nor stores
/// the Work history in its marker, and a marker left behind by a crash still
/// recovers the exact Works the transaction built.
#[test]
fn overlay_transaction_marker_stores_only_the_changed_works() {
    let _mode = ScopedOverlayWrites::set(true);
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("project-state/current.json");
    let works = temp.path().join("project-state/works.json");
    let events = temp.path().join("events.jsonl");
    let root = temp.path().join("repo");
    let projection = WorkspaceProjection::default_for_project(&root);
    let work_id = projection.id.clone();
    save_workspace_projection_to_path(&current, &projection).unwrap();
    let transact = |serial: i64, kind: WorkEventKind| {
        transact_workspace_state_at(&current, &works, &events, &root, |_, _, _| {
            Ok(((), vec![event(kind, &work_id, serial)]))
        })
        .unwrap();
    };
    transact(0, WorkEventKind::Start);
    let base = fs::read(&works).unwrap();

    transact(1, WorkEventKind::Update);
    assert_eq!(
        fs::read(&works).unwrap(),
        base,
        "works.json is not rewritten"
    );
    let stored = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert_eq!(stored.work_items[0].events.last().unwrap().id, "event-0001");

    // The transaction a crash interrupts right after its marker is durable.
    let mut next = stored.clone();
    next.apply_event(event(WorkEventKind::Update, &work_id, 2));
    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: WORKSPACE_STATE_TRANSACTION_VERSION,
        transaction_id: Some("interrupted".to_string()),
        current_path: current.clone(),
        work_items_path: works.clone(),
        current_precondition: Some(workspace_state_file_fingerprint(&current).unwrap()),
        work_items_precondition: Some(workspace_state_file_fingerprint(&works).unwrap()),
        projection: load_workspace_projection_from_path(&current)
            .unwrap()
            .unwrap(),
        work_items: Some(next.clone()),
        events_path: None,
        events: Vec::new(),
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    write_new_workspace_state_transaction_markers(&transaction).unwrap();
    let marker_path = pending_workspace_state_transaction_path(&current);
    let marker: serde_json::Value =
        serde_json::from_slice(&fs::read(&marker_path).unwrap()).unwrap();
    assert!(
        marker["work_items"].is_null(),
        "the marker holds no history"
    );
    assert_eq!(
        marker["work_items_delta"]["upserts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let pending = find_pending_workspace_state_transaction(std::slice::from_ref(&marker_path))
        .unwrap()
        .expect("pending transaction");
    assert_eq!(pending.work_items.as_ref(), Some(&next));

    // The next writer recovers it before doing its own work.
    transact_workspace_state_at(&current, &works, &events, &root, |_, items, _| {
        assert_eq!(items, &next, "the interrupted transaction was recovered");
        Ok(((), Vec::new()))
    })
    .unwrap();
    assert!(!marker_path.exists());
    assert_eq!(fs::read(&works).unwrap(), base);
    assert_eq!(
        load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap(),
        next
    );

    // The GUI's cache notices an update that leaves works.json untouched.
    let journal = temp.path().join("project-state/journal.jsonl");
    let mut cache = WorkItemsCache::new();
    let (before, _) = cache
        .load_or_synthesize_shared_from_paths(&works, &current, &journal, &root)
        .unwrap();
    assert_eq!(*before, next);
    drop(before);
    transact(3, WorkEventKind::Update);
    let (after, profile) = cache
        .load_or_synthesize_shared_from_paths(&works, &current, &journal, &root)
        .unwrap();
    assert!(!profile.cache_hit);
    assert_eq!(after.work_items[0].events.last().unwrap().id, "event-0003");
    assert_eq!(fs::read(&works).unwrap(), base);
}

/// Issue #8121: a host knows which `works.json` bytes it has decoded, so an
/// update and its close recovery check do not read and hash the whole file
/// again to find the proof bound to it.
#[test]
fn overlay_host_update_does_not_hash_the_whole_works_file_again() {
    let store = Store::new();
    for update in busy_work_updates().into_iter().take(3) {
        store.publish(&update, true);
    }
    store.assert_closes_are_proven(true);
    let works_len = fs::metadata(&store.works).unwrap().len() as usize;

    CLOSE_PROJECTION_LONGEST_HASHED.with(|longest| longest.set(0));
    store.publish(&[event(WorkEventKind::Update, "w", 95)], true);
    store.assert_closes_are_proven(true);

    let longest = CLOSE_PROJECTION_LONGEST_HASHED.with(std::cell::Cell::get);
    assert!(
        longest < works_len,
        "hashed {longest} bytes at once: the {works_len} byte works.json the host already holds"
    );
}

/// Issue #8121: a one-shot command reads the Works several times to answer
/// one request. It decodes them once, and still publishes the whole file.
#[test]
fn shared_reads_decode_the_works_once_and_still_publish_whole_files() {
    let store = Store::new();
    store.publish(&[event(WorkEventKind::Update, "w", 10)], true);
    let _writes = ScopedOverlayWrites::set(false);
    let _reads = ScopedSharedReads::set();

    let first = load_workspace_work_items_from_path(&store.works)
        .unwrap()
        .unwrap();
    assert_eq!(first.work_items[0].events.last().unwrap().id, "event-0010");
    let decoded = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = std::rc::Rc::clone(&decoded);
    let observer = ScopedWorkItemsDecodeObserver::set(move || seen.set(true));
    assert_eq!(
        load_workspace_work_items_from_path(&store.works)
            .unwrap()
            .unwrap(),
        first
    );
    workspace_state_file_fingerprint(&store.works).unwrap();
    assert!(!decoded.get(), "unchanged Works are not decoded again");
    drop(observer);

    let base = fs::read(&store.works).unwrap();
    let mut next = first.clone();
    next.apply_event(event(WorkEventKind::Update, "w", 11));
    save_workspace_work_items_projection_to_path(&store.works, &next).unwrap();
    assert_ne!(
        fs::read(&store.works).unwrap(),
        base,
        "the whole file is published"
    );
    assert_eq!(store.overlay(), None, "and it folds the overlay it found");
    assert_eq!(
        load_workspace_work_items_from_path(&store.works)
            .unwrap()
            .unwrap(),
        next
    );
    store.assert_closes_are_proven(false);
}

/// Issue #9051: a project whose Works are being read holds up no other.
#[test]
fn works_of_one_project_do_not_wait_for_another() {
    let (busy, other) = (Store::new(), Store::new());
    let _writes = ScopedOverlayWrites::set(false);
    let _reads = ScopedSharedReads::set();
    for store in [&busy, &other] {
        load_workspace_work_items_from_path(&store.works).unwrap();
    }
    let entry = known(&busy.works).expect("the Works are kept");
    let _reading = lock(&entry);
    for _ in 0..2 {
        assert!(load_workspace_work_items_from_path(&other.works)
            .unwrap()
            .is_some());
    }
    forget(&other.works);
    assert!(known(&other.works).is_none());
}

/// Issue #8121: a launch stages its Work event behind an external commit. On
/// a host its marker stores the Works the launch changed, as an ordinary
/// update's does, and the receipt binds that stored payload: nothing reads,
/// writes or hashes the whole history while a seat starts.
#[test]
fn overlay_launch_transaction_marker_stores_only_the_changed_works() {
    let _mode = ScopedOverlayWrites::set(true);
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("project-state/current.json");
    let works = temp.path().join("project-state/works.json");
    let events = temp.path().join("events.jsonl");
    let root = temp.path().join("repo");
    let projection = WorkspaceProjection::default_for_project(&root);
    let work_id = projection.id.clone();
    save_workspace_projection_to_path(&current, &projection).unwrap();
    transact_workspace_state_at(&current, &works, &events, &root, |_, _, _| {
        Ok(((), vec![event(WorkEventKind::Start, &work_id, 0)]))
    })
    .unwrap();
    let base = fs::read(&works).unwrap();
    let marker_path = pending_workspace_state_transaction_path(&current);
    let stage = |operation: &str, serial: i64, commit: &mut dyn FnMut() -> Result<()>| {
        transact_workspace_state_at_with_commit(
            &current,
            &works,
            &events,
            &root,
            operation,
            |_, _, _| Ok(((), vec![event(WorkEventKind::Update, &work_id, serial)])),
            commit,
        )
    };

    // The external owner commits while the Prepared marker is durable.
    let mut staged = None;
    stage("launch-1", 1, &mut || {
        staged = Some(fs::read(&marker_path).unwrap());
        Ok(())
    })
    .unwrap();
    let marker: serde_json::Value = serde_json::from_slice(&staged.unwrap()).unwrap();
    assert!(
        marker["work_items"].is_null(),
        "the marker holds no history"
    );
    assert_eq!(
        marker["work_items_delta"]["upserts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(marker["external_commit"]["phase"], "prepared");
    assert!(!marker_path.exists());
    assert_eq!(
        fs::read(&works).unwrap(),
        base,
        "works.json is not rewritten"
    );
    let published = load_workspace_work_items_from_path(&works)
        .unwrap()
        .unwrap();
    assert_eq!(
        published.work_items[0].events.last().unwrap().id,
        "event-0001"
    );
    // A retry of the resolved operation reads the same decision back.
    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "launch-1",
            ExternalWorkspaceCommitDecision::Commit,
        )
        .unwrap(),
        ExternalWorkspaceCommitResolution::Committed
    );

    // A launch whose external commit fails stays staged until it is rejected,
    // and a rejected launch leaves the Works as they were.
    stage("launch-2", 2, &mut || {
        Err(GwtError::Other("owner ledger refused".to_string()))
    })
    .unwrap_err();
    let pending = find_pending_workspace_state_transaction(std::slice::from_ref(&marker_path))
        .unwrap()
        .expect("staged launch");
    assert_eq!(
        pending.work_items.as_ref().unwrap().work_items[0]
            .events
            .last()
            .unwrap()
            .id,
        "event-0002"
    );
    let staged_hash = external_workspace_transaction_payload_hash(&pending).unwrap();
    assert_eq!(
        resolve_workspace_state_external_commit_at(
            &current,
            &works,
            "launch-2",
            ExternalWorkspaceCommitDecision::Reject,
        )
        .unwrap(),
        ExternalWorkspaceCommitResolution::Rejected
    );
    assert!(!marker_path.exists());
    assert_eq!(
        load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap(),
        published
    );
    let receipt: serde_json::Value = serde_json::from_slice(
        &fs::read(external_workspace_commit_receipt_path(
            &current, &works, "launch-2",
        ))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        receipt["transaction_payload_hash"], staged_hash,
        "the receipt binds the stored payload"
    );
}

/// Issue #8121: with seven projects open, a watcher decoded a history of
/// hundreds of megabytes each time only `current.json` had changed.
#[test]
fn a_watcher_decodes_the_works_again_only_when_they_changed() {
    let store = Store::new();
    let _reads = ScopedSharedReads::set();
    let decodes = || {
        // Another project took the place of this one.
        forget(&store.works);
        let decoded = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = std::rc::Rc::clone(&decoded);
        let _observer = ScopedWorkItemsDecodeObserver::set(move || seen.set(true));
        let answer = ensure_readable(&store.works);
        (decoded.get(), answer.is_ok())
    };
    assert_eq!(decodes(), (true, true));
    assert_eq!(decodes(), (false, true));

    store.publish(&[event(WorkEventKind::Update, "w", 2)], true);
    assert!(store.overlay().is_some());
    assert_eq!(decodes(), (false, true), "the base is the one read before");
    let good = store.overlay().unwrap();
    fs::write(
        overlay_path(&store.works),
        [&good[..], b"{broken\n"].concat(),
    )
    .unwrap();
    assert_eq!(decodes(), (false, false));
    assert_eq!(decodes(), (false, false), "an error is not remembered");
    fs::write(overlay_path(&store.works), &good).unwrap();
    assert_eq!(decodes(), (false, true));

    store.publish(&[event(WorkEventKind::Update, "w", 3)], false);
    assert_eq!(decodes(), (true, true));
    fs::write(&store.works, "{broken").unwrap();
    assert_eq!(decodes(), (true, false));
}

/// Issue #8631: the history of one busy project was forgotten, and decoded
/// again, whenever two others had been read.
#[test]
fn a_large_history_and_the_small_ones_do_not_push_each_other_out() {
    let big = LARGE_WORKS_BYTES + 1;
    let forgotten = |held: &[u64], incoming| works_to_forget(held, incoming, 100);
    assert_eq!(forgotten(&[big, 10, 20, 30], 40), [false; 4]);
    assert_eq!(forgotten(&[big, 10, 20, 30], big), [false; 4]);
    assert_eq!(
        forgotten(&[big, 10, big, 30], big),
        [true, false, false, false]
    );
    assert_eq!(
        forgotten(&[10, big, 20, 30], 41),
        [true, false, false, false]
    );
    assert_eq!(forgotten(&[90, 20, 30], 60), [true, true, false]);
    assert!(forgotten(&[], 500).is_empty());
}
