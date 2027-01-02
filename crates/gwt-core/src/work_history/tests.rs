use super::*;
use crate::{
    work_events_intake::{rebuild_work_events_with_shared_loader, SharedWorkEventsSource},
    workspace_projection::{
        append_workspace_work_event_to_path, emit_workspace_discard_event_if_absent_paths,
        emit_workspace_done_event_if_absent_paths, load_workspace_work_items_from_path,
        record_workspace_work_events_paths, save_workspace_work_items_projection_to_path, WorkEvent, WorkEventKind, WorkItem,
        WorkspaceExecutionContainerRef, WorkspaceStatusCategory, MAX_INLINE_WORK_EVENTS,
    },
};

const RULES: &str = "rules-1";

/// One project store and the sources its history is taken in from.
struct Store {
    _temp: tempfile::TempDir,
    works: PathBuf,
    closes: PathBuf,
    sources: BTreeMap<String, (SourcePlace, String)>,
}

impl Store {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("project-state");
        fs::create_dir_all(&state).unwrap();
        Self {
            works: state.join("works.json"),
            closes: state.join("work-events-closed.jsonl"),
            _temp: temp,
            sources: BTreeMap::new(),
        }
    }

    fn origin(&mut self, branch: &str, events: &[&WorkEvent]) {
        let place = SourcePlace {
            branch: Some(branch.to_owned()),
            root: None,
        };
        self.sources
            .insert(format!("ref:{branch}"), (place, lines(events)));
    }

    fn worktree(&mut self, name: &str, branch: &str, events: &[&WorkEvent]) {
        let place = SourcePlace {
            branch: Some(branch.to_owned()),
            root: Some(PathBuf::from(format!("/wt/{name}"))),
        };
        self.sources
            .insert(format!("worktree:{name}"), (place, lines(events)));
    }

    fn close(&self, event: &WorkEvent) {
        append_workspace_work_event_to_path(&self.closes, event).unwrap();
    }

    /// Discover every source as the host does: a source is looked into only
    /// when its revision moved.
    fn discover(&self) -> WorkHistory {
        let mut history = WorkHistory::open(&self.works).unwrap().unwrap();
        let gone = history
            .source_names()
            .filter(|name| !self.sources.contains_key(*name))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for name in gone {
            history.remove_source(&name);
        }
        for (name, (place, content)) in &self.sources {
            let revision = crate::work_events_intake::content_fingerprint(content);
            if history.is_current(name, &revision, place) {
                continue;
            }
            let ids = match history.content(&revision) {
                Some(ids) => ids.to_vec(),
                None => history.add_content(&revision, Some(content)).unwrap(),
            };
            history.set_source(name, &revision, place.clone(), ids.into_iter().collect());
        }
        history
    }

    fn pass(&self) -> WorkHistoryReport {
        self.discover().publish(Some(&self.closes), RULES).unwrap()
    }

    fn items(&self) -> Vec<WorkItem> {
        load_workspace_work_items_from_path(&self.works)
            .unwrap()
            .map(|works| works.work_items)
            .unwrap_or_default()
    }

    fn item(&self, id: &str) -> WorkItem {
        self.items().into_iter().find(|item| item.id == id).unwrap()
    }

    /// What the complete engine makes of the same sources in an empty store.
    fn rebuilt_from_scratch(&self) -> Vec<WorkItem> {
        let other = Self::new();
        let sources = self
            .sources
            .values()
            .map(|(place, content)| {
                SharedWorkEventsSource::new(
                    content.as_str(),
                    Some(WorkspaceExecutionContainerRef {
                        branch: place.branch.clone(),
                        worktree_path: place.root.clone(),
                        pr_number: None,
                        pr_url: None,
                        pr_state: None,
                    }),
                )
            })
            .collect();
        let closes = self.closes.exists().then(|| {
            fs::copy(&self.closes, &other.closes).unwrap();
            other.closes.as_path()
        });
        rebuild_work_events_with_shared_loader(&other.works, || Ok((sources, ())), closes, true)
            .unwrap();
        other.items()
    }
}

fn lines(events: &[&WorkEvent]) -> String {
    events
        .iter()
        .map(|event| serde_json::to_string(event).unwrap() + "\n")
        .collect()
}

fn at(second: i64) -> UtcTimestamp {
    "2026-12-01T00:00:00Z".parse::<UtcTimestamp>().unwrap() + time::Duration::seconds(second)
}

fn event(id: &str, kind: WorkEventKind, work: &str, second: i64) -> WorkEvent {
    let mut event = WorkEvent::new(kind, work, at(second));
    event.id = id.to_owned();
    event.title = Some(format!("Title of {work}"));
    event
}

fn on_branch(mut event: WorkEvent, branch: &str, path: Option<&str>) -> WorkEvent {
    event.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some(branch.to_owned()),
        worktree_path: path.map(PathBuf::from),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    event
}

/// Identical copies of one event are not kept twice (FR-011), and the order
/// of Works updated at the same instant is not part of the result.
fn comparable(mut items: Vec<WorkItem>) -> Vec<WorkItem> {
    for item in &mut items {
        item.duplicate_event_containers.clear();
    }
    items.sort_by(|left, right| left.id.cmp(&right.id));
    items
}

fn paths(item: &WorkItem) -> Vec<Option<PathBuf>> {
    item.execution_containers
        .iter()
        .map(|container| container.worktree_path.clone())
        .collect()
}

/// A small deterministic generator, so a failure names its seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % sides
    }
}

/// AC-002: any order, any batching, sources that come, go and move between
/// branches, and closes in between end where one complete rebuild does.
#[test]
fn any_batching_ends_where_a_complete_rebuild_does() {
    for seed in 0..40 {
        let mut dice = Dice(seed);
        let mut store = Store::new();
        let mut events = Vec::new();
        for index in 0..60 {
            let work = dice.roll(8);
            let kind = [
                WorkEventKind::Start,
                WorkEventKind::Update,
                WorkEventKind::Claim,
                WorkEventKind::Resume,
                WorkEventKind::Backfill,
            ][dice.roll(5)];
            let mut event = event(
                &format!("event-{index}"),
                kind,
                &format!("work-{work}"),
                dice.roll(200) as i64,
            );
            event.summary = Some(format!("summary {index}"));
            if dice.roll(3) > 0 {
                // Mostly one session per Work, sometimes one across two.
                event.agent_session_id = Some(format!("session-{}", work / (1 + dice.roll(2))));
            }
            let event = match dice.roll(4) {
                0 => event,
                1 => on_branch(event, &format!("work/{work}"), None),
                _ => on_branch(event, &format!("work/{work}"), Some(".")),
            };
            events.push(event);
        }
        let places = |dice: &mut Dice, store: &mut Store, count: usize| {
            for _ in 0..count {
                let held = events
                    .iter()
                    .filter(|_| dice.roll(3) == 0)
                    .collect::<Vec<_>>();
                let branch = format!("work/{}", dice.roll(8));
                if dice.roll(2) == 0 {
                    store.origin(&branch, &held);
                } else {
                    store.worktree(&format!("tree-{}", dice.roll(3)), &branch, &held);
                }
            }
        };
        for step in 0..6 {
            let count = 1 + dice.roll(3);
            places(&mut dice, &mut store, count);
            if dice.roll(3) == 0 {
                let work = dice.roll(8);
                store.close(&event(
                    &format!("close-{step}"),
                    WorkEventKind::Done,
                    &format!("work-{work}"),
                    dice.roll(200) as i64,
                ));
            }
            store.pass();
        }
        // The complete rebuild only knows what is still there, so let every
        // event that was ever offered be there.
        let everything = events.iter().collect::<Vec<_>>();
        store.origin("everything", &everything);
        store.pass();
        assert_eq!(
            comparable(store.items()),
            comparable(store.rebuilt_from_scratch()),
            "seed {seed}"
        );
        assert_eq!(store.pass().applied, 0, "seed {seed} settles");
    }
}

/// AC-003, AC-004: one new event folds its own Work, and an event another
/// branch already had writes nothing.
#[test]
fn only_the_concerned_work_is_folded_and_a_known_event_writes_nothing() {
    let mut store = Store::new();
    let first = event("a1", WorkEventKind::Start, "work-a", 1);
    let second = event("b1", WorkEventKind::Start, "work-b", 2);
    store.origin("one", &[&first]);
    store.origin("two", &[&second]);
    assert!(store.pass().rebuilt);

    let before = fs::read(&store.works).unwrap();
    let untouched = store.item("work-b");
    store.origin("three", &[&first, &second]);
    let report = store.pass();
    assert_eq!(
        (report.applied, report.refolded, report.rebuilt),
        (0, 0, false)
    );
    assert_eq!(fs::read(&store.works).unwrap(), before);

    let added = event("a2", WorkEventKind::Update, "work-a", 3);
    store.origin("one", &[&first, &added]);
    let report = store.pass();
    assert_eq!(
        (report.applied, report.refolded, report.rebuilt),
        (1, 1, false)
    );
    assert_eq!(store.item("work-a").events.len(), 2);
    assert_eq!(store.item("work-b"), untouched);
}

/// AC-005, AC-007: an accepted event outlives every branch that held it, also
/// when the projection is built again.
#[test]
fn history_outlives_its_sources_and_the_projection() {
    let mut store = Store::new();
    let kept = event("a1", WorkEventKind::Start, "work-a", 1);
    let only_there = event("b1", WorkEventKind::Start, "work-b", 2);
    store.origin("main", &[&kept]);
    store.origin("gone", &[&only_there]);
    store.pass();
    let before = store.items();

    store.sources.remove("ref:gone");
    let report = store.pass();
    assert_eq!((report.applied, report.rebuilt), (0, false));
    assert_eq!(store.items(), before);

    fs::remove_file(&store.works).unwrap();
    assert!(store.pass().rebuilt);
    assert_eq!(store.items(), before);
}

/// AC-006: "." is the checkout of the event's branch, for as long as it is.
#[test]
fn a_portable_event_follows_the_checkout_of_its_branch() {
    let mut store = Store::new();
    let started = on_branch(
        event("a1", WorkEventKind::Start, "work-a", 1),
        "work/a",
        Some("."),
    );
    store.origin("work/a", &[&started]);
    store.pass();
    assert_eq!(paths(&store.item("work-a")), [None]);

    store.worktree("one", "work/a", &[&started]);
    store.pass();
    assert_eq!(paths(&store.item("work-a")), [Some("/wt/one".into())]);

    store.worktree("one", "work/other", &[&started]);
    let report = store.pass();
    assert_eq!((report.refolded, report.rebuilt), (1, false));
    assert_eq!(paths(&store.item("work-a")), [None]);

    store.worktree("two", "work/a", &[&started]);
    store.pass();
    store.sources.remove("worktree:two");
    store.pass();
    assert_eq!(paths(&store.item("work-a")), [None]);
}

/// AC-008: a pass that stopped after the corpus, or after the Works, is
/// repeated with the outcome it would have had.
#[test]
fn a_pass_that_stopped_halfway_is_repeated() {
    let mut store = Store::new();
    let first = event("a1", WorkEventKind::Start, "work-a", 1);
    store.origin("one", &[&first]);
    store.pass();
    let ledger = store.works.with_file_name(DIR).join(LEDGER_FILE);
    let (old_ledger, old_works) = (fs::read(&ledger).unwrap(), fs::read(&store.works).unwrap());

    let added = event("a2", WorkEventKind::Update, "work-a", 3);
    store.origin("one", &[&first, &added]);
    store.pass();
    let expected = store.items();

    // The Works were published, the ledger was not.
    fs::write(&ledger, &old_ledger).unwrap();
    assert_eq!(store.pass().applied, 0);
    assert_eq!(store.items(), expected);

    // Neither was; the corpus already holds the event.
    fs::write(&ledger, &old_ledger).unwrap();
    fs::write(&store.works, &old_works).unwrap();
    assert_eq!(store.pass().applied, 1);
    assert_eq!(store.items(), expected);
    let corpus = fs::read_to_string(store.works.with_file_name(DIR).join(CORPUS_FILE)).unwrap();
    assert_eq!(corpus.lines().count(), 2);
}

/// FR-017: without a ledger the sources are read again, and what only the
/// corpus or only the projection holds is not dropped.
#[test]
fn a_number_means_the_same_event_for_as_long_as_the_numbering_stands() {
    let mut store = Store::new();
    let first = event("e1", WorkEventKind::Start, "w1", 1);
    let second = event("e2", WorkEventKind::Start, "w2", 2);
    store.origin("work/1", &[&first]);
    let numbering = |store: &Store| {
        let history = store.discover();
        let numbering = history.numbering();
        history.publish(Some(&store.closes), RULES).unwrap();
        numbering
    };
    let published = numbering(&store);
    assert_eq!(numbering(&store), published);
    store.origin("work/2", &[&second]);
    assert_eq!(numbering(&store), published);
    assert_eq!(numbering(&store), published);

    // Another event took the name of one: the name alone no longer tells.
    store.origin("work/3", &[&event("e2", WorkEventKind::Start, "w3", 2)]);
    let two_of_a_name = numbering(&store);
    assert_ne!(two_of_a_name, published);
    assert_eq!(numbering(&store), two_of_a_name);
    let published = two_of_a_name;

    // Whoever comes after a pass that was not published begins anew.
    drop(store.discover());
    let after = numbering(&store);
    assert_ne!(after, published);
    assert_eq!(numbering(&store), after);

    // Somebody else took events in, or the ledger is gone.
    let ledger = store.works.with_file_name(DIR).join(LEDGER_FILE);
    fs::remove_file(&ledger).unwrap();
    let anew = numbering(&store);
    assert_ne!(anew, after);
    let mine = numberings().remove(&store.works.with_file_name(DIR));
    store.origin("work/4", &[&event("e3", WorkEventKind::Start, "w3", 3)]);
    numbering(&store);
    numberings().insert(store.works.with_file_name(DIR), mine.unwrap());
    assert_ne!(numbering(&store), anew);
}

#[test]
fn a_lost_ledger_or_corpus_drops_no_history() {
    let mut store = Store::new();
    let kept = event("a1", WorkEventKind::Start, "work-a", 1);
    let gone = event("b1", WorkEventKind::Start, "work-b", 2);
    store.origin("main", &[&kept]);
    store.origin("gone", &[&gone]);
    store.pass();
    store.sources.remove("ref:gone");
    store.pass();
    let before = store.items();
    let dir = store.works.with_file_name(DIR);

    fs::write(dir.join(LEDGER_FILE), "damaged").unwrap();
    fs::remove_file(&store.works).unwrap();
    store.pass();
    assert_eq!(store.items(), before, "the corpus alone holds work-b");

    fs::remove_file(dir.join(CORPUS_FILE)).unwrap();
    store.pass();
    assert_eq!(store.items(), before, "the projection alone holds work-b");

    // Without the list of read content, content is read again and recognized.
    fs::remove_file(dir.join(CONTENTS_FILE)).unwrap();
    store.origin("copy", &[&kept]);
    assert_eq!(store.pass().applied, 0);
    let corpus = fs::read_to_string(dir.join(CORPUS_FILE)).unwrap();
    assert_eq!(corpus.lines().count(), 1);
    assert_eq!(store.items(), before);

    // Damage behind an intact length shows when the corpus is needed.
    let damaged = fs::read(dir.join(CORPUS_FILE)).unwrap();
    fs::write(dir.join(CORPUS_FILE), vec![b'x'; damaged.len()]).unwrap();
    let added = event("a2", WorkEventKind::Update, "work-a", 3);
    store.origin("main", &[&kept, &added]);
    let mut history = WorkHistory::open(&store.works).unwrap().unwrap();
    assert!(history.add_content("new", Some(&lines(&[&added]))).is_err());
    drop(history);
    store.pass();
    assert_eq!(store.item("work-a").events.len(), 2);
    assert_eq!(store.items().len(), 2);
}

/// A corpus that cannot be read for a moment is not replaced by an empty one.
/// A new project has no event yet, so there is no corpus file either.
#[test]
fn a_store_without_events_is_not_taken_for_a_broken_one() {
    let mut store = Store::new();
    for _ in 0..3 {
        assert_eq!(store.pass().applied, 0);
    }
    store.origin("work/one", &[&event("one", WorkEventKind::Start, "w1", 1)]);
    assert_eq!(store.pass().applied, 1);
    assert_eq!(store.items().len(), 1);
}

#[test]
fn a_corpus_that_cannot_be_read_now_is_kept() {
    let mut store = Store::new();
    let kept = event("b1", WorkEventKind::Start, "work-b", 1);
    store.origin("main", &[&kept]);
    store.pass();
    let dir = store.works.with_file_name(DIR);
    let corpus = dir.join(CORPUS_FILE);
    let aside = dir.join("aside");
    fs::remove_file(dir.join(LEDGER_FILE)).unwrap();
    fs::rename(&corpus, &aside).unwrap();
    // Reading a directory fails, and not because nothing is there.
    fs::create_dir(&corpus).unwrap();
    assert!(WorkHistory::open(&store.works).is_err());
    fs::remove_dir(&corpus).unwrap();
    fs::rename(&aside, &corpus).unwrap();
    store.pass();
    assert_eq!(store.items().len(), 1);
    assert_eq!(fs::read_to_string(&corpus).unwrap().lines().count(), 1);
}

/// AC-009: a line nobody can read hides neither its neighbours nor itself
/// from a later version.
#[test]
fn an_unreadable_line_hides_nothing_else() {
    let mut store = Store::new();
    let readable = event("a1", WorkEventKind::Start, "work-a", 1);
    let place = SourcePlace::default();
    let content = format!(
        "{{\"id\":\n{}{{\"id\":\"x\",\"work_item_id\":\"work-x\",\"kind\":\"from-the-future\",\"updated_at\":\"2026-12-01T00:00:00Z\"}}\n",
        lines(&[&readable])
    );
    store
        .sources
        .insert("ref:one".into(), (place.clone(), content.clone()));
    store.pass();
    assert_eq!(store.items().len(), 1);

    let revision = crate::work_events_intake::content_fingerprint(&content);
    let mut history = store.discover();
    assert!(history.is_current("ref:one", &revision, &place));
    history.ledger.rejected_by = "an older version".into();
    history.reread_rejected();
    assert!(!history.is_current("ref:one", &revision, &place));
    assert!(history.content(&revision).is_none());
}

/// AC-010: a writer that comes in between is folded in, not overwritten.
#[test]
fn a_concurrent_writer_is_never_overwritten() {
    let mut store = Store::new();
    let first = event("a1", WorkEventKind::Start, "work-a", 1);
    store.origin("one", &[&first]);
    store.pass();

    let base = WorkItemsFoldBase::capture(&store.works).unwrap();
    let stale = base.projection().unwrap().clone();
    let mut theirs = stale.clone();
    theirs.apply_event(event("b1", WorkEventKind::Start, "work-b", 2));
    save_workspace_work_items_projection_to_path(&store.works, &theirs).unwrap();
    assert!(!base.publish(&stale, || Ok(true)).unwrap());
    assert_eq!(store.items().len(), 2);

    let base = WorkItemsFoldBase::capture(&store.works).unwrap();
    assert!(!base.publish(&stale, || Ok(false)).unwrap());

    // An event only the projection holds survives the next fold of its Work.
    let added = event("b2", WorkEventKind::Update, "work-b", 3);
    store.origin("one", &[&first, &added]);
    store.pass();
    assert_eq!(store.item("work-b").events.len(), 2);
}

/// A close row the projection lacks is folded with the Work's own rows, and
/// the rest of the log is not read again.
#[test]
fn close_rows_are_folded_once_and_only_for_their_work() {
    let mut store = Store::new();
    let events = (0..300)
        .map(|index| {
            event(
                &format!("start-{index}"),
                WorkEventKind::Start,
                &format!("work-{index}"),
                index,
            )
        })
        .collect::<Vec<_>>();
    store.origin("main", &events.iter().collect::<Vec<_>>());
    store.pass();
    for index in 0..299 {
        store.close(&event(
            &format!("done-{index}"),
            WorkEventKind::Done,
            &format!("work-{index}"),
            1_000 + index,
        ));
    }
    store.pass();
    assert_eq!(
        store.item("work-7").status_category,
        WorkspaceStatusCategory::Done
    );
    assert_ne!(
        store.item("work-299").status_category,
        WorkspaceStatusCategory::Done
    );
    assert_eq!(
        comparable(store.items()),
        comparable(store.rebuilt_from_scratch())
    );

    store.close(&event("done-299", WorkEventKind::Done, "work-299", 2_000));
    let report = store.pass();
    assert_eq!((report.applied, report.refolded), (1, 1));
    assert_eq!(
        store.item("work-299").status_category,
        WorkspaceStatusCategory::Done
    );
    assert_eq!(
        store.pass(),
        WorkHistoryReport {
            bytes_written: 0,
            applied: 0,
            refolded: 0,
            ..report
        }
    );

    // A log that did not only grow is indexed again from its start.
    fs::write(
        &store.closes,
        lines(&[&event("other", WorkEventKind::Done, "work-1", 1_500)]),
    )
    .unwrap();
    store.pass();
    assert!(store
        .item("work-1")
        .events
        .iter()
        .any(|event| event.id == "done-1"));
}

/// Issue #4508: a Work whose history was cut keeps its folded state, whatever
/// is offered again.
#[test]
fn a_compacted_work_neither_grows_back_nor_reopens() {
    let mut store = Store::new();
    let events = (0..MAX_INLINE_WORK_EVENTS as i64 * 3)
        .map(|index| {
            let mut event = event(
                &format!("event-{index:04}"),
                WorkEventKind::Update,
                "work-a",
                index,
            );
            event.agent_session_id = Some(format!("session-{index}"));
            event
        })
        .collect::<Vec<_>>();
    store.origin("main", &events.iter().collect::<Vec<_>>());
    store.pass();
    let compacted = store.item("work-a");
    assert_eq!(compacted.events.len(), MAX_INLINE_WORK_EVENTS);

    store.worktree("one", "main", &events.iter().collect::<Vec<_>>());
    store.pass();
    let late = event("late", WorkEventKind::Update, "work-a", 5);
    store.origin("late", &[&late]);
    store.pass();
    assert_eq!(store.item("work-a"), compacted);

    store.close(&event("done", WorkEventKind::Done, "work-a", 10_000));
    store.pass();
    let closed = store.item("work-a");
    assert_eq!(closed.status_category, WorkspaceStatusCategory::Done);
    let too_late = event("too-late", WorkEventKind::Update, "work-a", 9_000);
    store.origin("late", &[&late, &too_late]);
    store.pass();
    assert_eq!(store.item("work-a"), closed);
    let mut reopened = event("resume", WorkEventKind::Resume, "work-a", 11_000);
    reopened.status_category = Some(WorkspaceStatusCategory::Active);
    store.origin("late", &[&reopened]);
    store.pass();
    assert_ne!(
        store.item("work-a").status_category,
        WorkspaceStatusCategory::Done
    );
}

/// A Work whose history was cut still decides who owns its sessions: events
/// refused before the cut stay refused, and none that were accepted go.
///
/// The seeds are spread over tests that run side by side: in one test they took
/// longer than everything else at the end of a coverage run.
fn assert_cut_histories_grow_like_a_complete_rebuild(seeds: std::ops::Range<u64>) {
    for seed in seeds {
        let mut dice = Dice(1_000 + seed);
        let mut store = Store::new();
        let events = (0..500)
            .map(|index| {
                // Three busy Works on branches of their own, four quiet ones;
                // their sessions now and then turn up in another Work.
                let work = [0, 1, 2, 0, 1, 2, 3 + dice.roll(4)][dice.roll(7)];
                let mut event = event(
                    &format!("event-{index:04}"),
                    if dice.roll(4) == 0 {
                        WorkEventKind::Claim
                    } else {
                        WorkEventKind::Update
                    },
                    &format!("work-{work}"),
                    index,
                );
                event.progress_summary = Some(format!("progress {index}"));
                let owner = if dice.roll(12) == 0 {
                    dice.roll(7)
                } else {
                    work
                };
                event.agent_session_id = Some(format!("session-{owner}"));
                let path = (dice.roll(2) == 0).then_some(".");
                on_branch(event, &format!("work/{work}"), path)
            })
            .collect::<Vec<_>>();
        let mut offered = 0;
        while offered < events.len() {
            offered = (offered + 1 + dice.roll(60)).min(events.len());
            store.origin("main", &events[..offered].iter().collect::<Vec<_>>());
            if dice.roll(2) == 0 {
                let held = events[..offered].iter().collect::<Vec<_>>();
                store.worktree("one", &format!("work/{}", dice.roll(3)), &held);
            }
            store.pass();
        }
        assert_eq!(
            comparable(store.items()),
            comparable(store.rebuilt_from_scratch()),
            "seed {seed}"
        );
        // Folding everything again changes nothing either.
        let report = store
            .discover()
            .publish(Some(&store.closes), "rules-2")
            .unwrap();
        assert_eq!((report.rebuilt, report.applied), (true, 0), "seed {seed}");
    }
}

#[test]
fn cut_histories_grow_like_a_complete_rebuild_seeds_0_to_2() {
    assert_cut_histories_grow_like_a_complete_rebuild(0..3);
}

#[test]
fn cut_histories_grow_like_a_complete_rebuild_seeds_3_to_5() {
    assert_cut_histories_grow_like_a_complete_rebuild(3..6);
}

#[test]
fn cut_histories_grow_like_a_complete_rebuild_seeds_6_to_8() {
    assert_cut_histories_grow_like_a_complete_rebuild(6..9);
}

#[test]
fn cut_histories_grow_like_a_complete_rebuild_seeds_9_to_11() {
    assert_cut_histories_grow_like_a_complete_rebuild(9..12);
}

/// Issue #9838: a close stays on the host that made it. The PR record of
/// another host carries the status its Work had there, and says nothing of ours.
#[test]
fn a_pr_recorded_by_a_finished_host_keeps_the_work_running_here() {
    let mut store = Store::new();
    let start = event("start", WorkEventKind::Start, "work-shared", 1);
    let mut working = event("working", WorkEventKind::Update, "work-shared", 2);
    working.status_category = Some(WorkspaceStatusCategory::Active);
    let mut pr = event("pr", WorkEventKind::Pr, "work-shared", 3);
    pr.status_category = Some(WorkspaceStatusCategory::Done);
    pr.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some("work/shared".into()),
        worktree_path: None,
        pr_number: Some(8852),
        pr_url: Some("https://example.test/pull/8852".into()),
        pr_state: Some("OPEN".into()),
    });
    store.worktree("mine", "work/shared", &[&start, &working]);
    store.pass();
    store.origin("work/shared", &[&start, &pr]);
    store.pass();

    let work = store.item("work-shared");
    assert_eq!(work.status_category, WorkspaceStatusCategory::Active);
    assert_eq!(work.completed_at, None);
    assert!(work.execution_containers.iter().any(|container| {
        container.pr_number == Some(8852) && container.pr_state.as_deref() == Some("OPEN")
    }));
    let kept = work.events.iter().find(|event| event.id == "pr").unwrap();
    assert_eq!(kept.status_category, Some(WorkspaceStatusCategory::Done));
    let rebuilt = store.rebuilt_from_scratch();
    assert_eq!(rebuilt[0].status_category, WorkspaceStatusCategory::Active);

    // Closing it here still finishes it, whatever the PR record says.
    store.close(&event("close", WorkEventKind::Done, "work-shared", 4));
    store.pass();
    assert_eq!(store.item("work-shared").completed_at, Some(at(4)));
}

/// Issue #9838 (AC-1, AC-2) where a history is cut. A running Work takes in
/// the PR record of a finished host that is newer than its cut: its own
/// container gets the PR, the Work stays running, and the PR stays after the
/// record itself is cut. A record the cut already covers is left out, as any
/// late event is (Issue #4508): it closes nothing, and names no PR on the
/// container the Work has. Whether a cut Work should still get that PR is not
/// decided here.
#[test]
fn a_cut_work_keeps_running_and_keeps_the_pr_of_the_record_it_took_in() {
    let total = MAX_INLINE_WORK_EVENTS as i64 + 5;
    let pr_record = |id: &str, second: i64, number: u64| {
        let mut pr = event(id, WorkEventKind::Pr, SHARED, second);
        pr.status_category = Some(WorkspaceStatusCategory::Done);
        pr.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/shared".into()),
            worktree_path: None,
            pr_number: Some(number),
            pr_url: Some(format!("https://example.test/pull/{number}")),
            pr_state: Some("OPEN".into()),
        });
        pr
    };
    let beat = |second: i64| {
        let id = format!("beat-{second}");
        let mut beat = event(&id, WorkEventKind::Update, SHARED, second);
        beat.status_category = Some(WorkspaceStatusCategory::Active);
        beat
    };
    // The one container of the Work: its checkout here, and the PR it names.
    let pr_of = |work: &WorkItem| {
        let [container] = work.execution_containers.as_slice() else {
            panic!("one container: {:?}", work.execution_containers);
        };
        assert_eq!(container.worktree_path, Some(PathBuf::from("/wt/mine")));
        (container.pr_number, container.pr_state.clone())
    };
    let runs = |work: &WorkItem, when: &str| {
        assert_eq!(
            work.status_category,
            WorkspaceStatusCategory::Active,
            "{when}"
        );
        assert_eq!(work.completed_at, None, "{when}");
        assert!(!work.is_terminal(), "{when}");
    };
    for engine in ["incremental", "complete"] {
        let mut store = Store::new();
        store.close(&event("other", WorkEventKind::Done, "work-other", 1));
        let take_in = |store: &Store| match engine {
            "incremental" => drop(store.pass()),
            _ => store.pass_of(engine),
        };
        let start = event("start", WorkEventKind::Start, SHARED, 1);
        let mut mine = vec![on_branch(start, "work/shared", Some("."))];
        mine.extend((2..=total).map(beat));
        store.worktree("mine", "work/shared", &mine.iter().collect::<Vec<_>>());
        take_in(&store);
        let cut = store.item(SHARED);
        let through = cut.events_compacted_through().expect("the history is cut");
        runs(&cut, &format!("{engine}: before any PR record"));
        assert_eq!(pr_of(&cut), (None, None), "{engine}");

        // Older than the cut: the rule of before leaves it out.
        let covered = pr_record("pr-covered", 3, 8851);
        assert!(covered.updated_at <= through);
        store.origin("work/shared", &[&covered]);
        take_in(&store);
        let work = store.item(SHARED);
        runs(&work, &format!("{engine}: a record the cut covers"));
        assert_eq!(pr_of(&work), (None, None), "{engine}");
        if engine == "incremental" {
            assert_eq!(work, cut, "the record is left out whole");
        }

        // Newer than the cut: taken in.
        let taken = pr_record("pr-taken", total + 100, 8852);
        assert!(taken.updated_at > through);
        store.origin("work/shared", &[&covered, &taken]);
        take_in(&store);
        let work = store.item(SHARED);
        runs(&work, &format!("{engine}: a record newer than the cut"));
        assert_eq!(pr_of(&work), (Some(8852), Some("OPEN".into())), "{engine}");
        assert_eq!(
            work.events.iter().find(|event| event.id == "pr-taken"),
            Some(&taken),
            "{engine}: the record stays as it was written"
        );

        // The Work goes on until the record itself is cut, and is folded
        // once more under other rules.
        mine.extend((total + 200..total + 200 + total).map(beat));
        store.worktree("mine", "work/shared", &mine.iter().collect::<Vec<_>>());
        for again in [false, true] {
            if again {
                store.pass_of(engine);
            } else {
                take_in(&store);
            }
            let work = store.item(SHARED);
            runs(&work, &format!("{engine}: after the record is cut, {again}"));
            assert!(work.events.iter().all(|event| event.id != "pr-taken"));
            assert_eq!(pr_of(&work), (Some(8852), Some("OPEN".into())), "{engine}");
        }
    }
}

/// Issue #9838: Works that the rules of before closed by a PR record stand as
/// what happened here says, and so does a cut one whose own close is known.
#[test]
fn new_rules_undo_the_closes_that_came_from_a_pr_record() {
    let cut = MAX_INLINE_WORK_EVENTS as i64 + 5;
    for (later, close) in [
        (1, None),
        (cut, Some(WorkEventKind::Done)),
        (cut, Some(WorkEventKind::Discard)),
    ] {
        let mut store = Store::new();
        let start = event("start", WorkEventKind::Start, "work-shared", 1);
        let mut pr = event("pr", WorkEventKind::Pr, "work-shared", 2);
        pr.status_category = Some(WorkspaceStatusCategory::Done);
        let beats = (0..later)
            .map(|beat| {
                let mut update = event(
                    &format!("beat-{beat}"),
                    WorkEventKind::Update,
                    "work-shared",
                    4 + beat,
                );
                update.status_category = Some(WorkspaceStatusCategory::Active);
                update
            })
            .collect::<Vec<_>>();
        store.origin("work/shared", &[&start, &pr]);
        store.worktree("mine", "work/shared", &beats.iter().collect::<Vec<_>>());
        if let Some(kind) = close {
            store.close(&event("close", kind, "work-shared", 3));
        }
        store.pass();
        let right = store.item("work-shared");
        assert_eq!(right.is_terminal(), close.is_some());
        assert_eq!(right.events_compacted_through().is_some(), later > 1);

        // As it was stored before.
        let mut works = load_workspace_work_items_from_path(&store.works)
            .unwrap()
            .unwrap();
        let closed = &mut works.work_items[0];
        closed.status_category = WorkspaceStatusCategory::Done;
        closed.completed_at = Some(pr.updated_at);
        (closed.discarded, closed.discarded_at) = (false, None);
        closed
            .events
            .retain(|event| !["pr", "close"].contains(&event.id.as_str()));
        closed.events.insert(0, pr.clone());
        save_workspace_work_items_projection_to_path(&store.works, &works).unwrap();

        let mut history = store.discover();
        history.ledger.fold_version = Some("rules-0".into());
        history.publish(Some(&store.closes), RULES).unwrap();
        let now = store.item("work-shared");
        let standing = |item: &WorkItem| {
            (
                item.status_category,
                item.completed_at,
                item.discarded_at,
                item.updated_at,
                item.current_terminal_event().map(|event| event.id.clone()),
            )
        };
        assert_eq!(standing(&now), standing(&right), "{later} later, {close:?}");
    }
}

/// How the history of a Work reached its stored length.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Growth {
    /// Its own updates, recorded as they happen.
    Recorded,
    /// Updates a pass of this engine folded.
    TakenIn,
}

/// What is left of the machine-local close log.
#[derive(Debug, Clone, Copy, PartialEq)]
enum CloseLog {
    Kept,
    Gone,
    /// Only the rows before the close are left.
    Short,
}

const SHARED: &str = "work-shared";
/// The last whole history, the first cut one, and one whose cut dropped the
/// close made here.
const TOTALS: [usize; 3] = [
    MAX_INLINE_WORK_EVENTS,
    MAX_INLINE_WORK_EVENTS + 1,
    MAX_INLINE_WORK_EVENTS + 5,
];

impl Store {
    fn record(&self, events: &[WorkEvent]) {
        let shard = self.works.with_file_name("work-events.jsonl");
        record_workspace_work_events_paths(&self.works, &shard, events.to_vec()).unwrap();
    }

    /// Everything the host wrote about a Work that the rules of before closed
    /// by a PR record, in the order it wrote it, until `total` events are
    /// known. The Work was closed here too, or not.
    fn closed_by_a_pr_record(
        close: Option<WorkEventKind>,
        total: usize,
        growth: Growth,
        log: CloseLog,
    ) -> Self {
        let beat = |index: usize, second| {
            let id = format!("beat-{index}");
            let mut beat = event(&id, WorkEventKind::Update, SHARED, second);
            beat.status_category = Some(WorkspaceStatusCategory::Active);
            beat
        };
        let mut store = Self::new();
        let mut mine = vec![event("start", WorkEventKind::Start, SHARED, 1), beat(0, 2)];
        store.record(&mine);
        store.close(&event("other", WorkEventKind::Done, "work-other", 3));
        let before_the_close = fs::read(&store.closes).unwrap();
        if let Some(kind) = close {
            let emit = match kind {
                WorkEventKind::Discard => emit_workspace_discard_event_if_absent_paths,
                _ => emit_workspace_done_event_if_absent_paths,
            };
            assert!(emit(&store.works, &store.closes, SHARED, at(5)).unwrap());
        }

        // The older PR record of another host arrives, and closed the Work.
        let mut pr = event("pr", WorkEventKind::Pr, SHARED, 4);
        pr.status_category = Some(WorkspaceStatusCategory::Done);
        let mut works = load_workspace_work_items_from_path(&store.works)
            .unwrap()
            .unwrap();
        let item = works
            .work_items
            .iter_mut()
            .find(|item| item.id == SHARED)
            .unwrap();
        item.events.push(pr.clone());
        item.events.sort_by_key(|event| event.updated_at);
        item.status_category = WorkspaceStatusCategory::Done;
        item.completed_at = Some(pr.updated_at);
        (item.discarded, item.discarded_at) = (false, None);
        let known = item.events.len();
        save_workspace_work_items_projection_to_path(&store.works, &works).unwrap();

        let later = (known..total)
            .map(|index| beat(index, 10 + index as i64))
            .collect::<Vec<_>>();
        match growth {
            Growth::Recorded => {
                // The last one is recorded onto a history read back, and cut,
                // from the store.
                let (most, last) = later.split_at(later.len() - 1);
                store.record(most);
                store.record(last);
            }
            Growth::TakenIn => {
                // A pass stores what it folded, its oldest events cut already.
                for event in &later {
                    works.apply_event(event.clone());
                }
                works.compact_inline_events();
                save_workspace_work_items_projection_to_path(&store.works, &works).unwrap();
            }
        }
        mine.extend(later);
        store.origin("other", &[&pr]);
        store.worktree("mine", "work/shared", &mine.iter().collect::<Vec<_>>());
        match log {
            CloseLog::Kept => {}
            CloseLog::Gone => fs::remove_file(&store.closes).unwrap(),
            CloseLog::Short => fs::write(&store.closes, before_the_close).unwrap(),
        }

        let item = store.item(SHARED);
        let cut = item.events_compacted_through().is_some();
        assert_eq!(cut, total > MAX_INLINE_WORK_EVENTS);
        let stored = item.current_terminal_event().map(|close| close.kind);
        assert_eq!(stored, Some(WorkEventKind::Pr));
        store
    }

    /// One pass by either engine after an update brought other rules.
    fn pass_of(&self, engine: &str) {
        if engine == "incremental" {
            let mut history = self.discover();
            history.ledger.fold_version = Some("rules-0".into());
            history.publish(Some(&self.closes), RULES).unwrap();
            return;
        }
        let sources = self
            .sources
            .values()
            .map(|(place, content)| {
                let container = WorkspaceExecutionContainerRef {
                    branch: place.branch.clone(),
                    worktree_path: place.root.clone(),
                    pr_number: None,
                    pr_url: None,
                    pr_state: None,
                };
                SharedWorkEventsSource::new(content.as_str(), Some(container))
            })
            .collect();
        let load = || Ok((sources, ()));
        rebuild_work_events_with_shared_loader(&self.works, load, Some(&self.closes), true)
            .unwrap();
    }
}

/// Issue #9838: a Work closed by a PR record opens again only when its whole
/// history is at hand and holds no close made here. Once the oldest events are
/// cut, a close that nothing names any more may be among them: the Work stays
/// as it was stored, whichever engine runs.
fn assert_closes_survive(close: Option<WorkEventKind>) {
    let mut wrong = Vec::new();
    for total in TOTALS {
        for growth in [Growth::Recorded, Growth::TakenIn] {
            if growth == Growth::TakenIn && total <= MAX_INLINE_WORK_EVENTS {
                continue; // Nothing is cut: both ways store the same.
            }
            for log in [CloseLog::Kept, CloseLog::Gone, CloseLog::Short] {
                for order in [
                    ["incremental", "complete", "complete"],
                    ["complete", "incremental", "complete"],
                ] {
                    let store = Store::closed_by_a_pr_record(close, total, growth, log);
                    let closed = total > MAX_INLINE_WORK_EVENTS || close.is_some();
                    for (pass, engine) in order.into_iter().enumerate() {
                        store.pass_of(engine);
                        if store.item(SHARED).is_terminal() != closed {
                            wrong.push(format!(
                                "{total} events, {growth:?}, log {log:?}, pass {pass} of {order:?}"
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

#[test]
fn a_work_without_a_close_made_here_opens_only_with_its_whole_history() {
    assert_closes_survive(None);
}

#[test]
fn a_work_done_here_after_a_pr_record_stays_closed() {
    assert_closes_survive(Some(WorkEventKind::Done));
}

#[test]
fn a_work_discarded_here_after_a_pr_record_stays_closed() {
    assert_closes_survive(Some(WorkEventKind::Discard));
}

/// Issue #9838: a close made here takes the place of the PR record when it is
/// known. When it is not, nothing about the stored close changes.
#[test]
fn a_cut_work_gets_the_close_made_here_or_keeps_the_stored_one() {
    let close_of = |item: &WorkItem| {
        (
            item.status_category,
            item.completed_at,
            item.discarded_at,
            item.current_terminal_event().cloned(),
        )
    };
    for kind in [WorkEventKind::Done, WorkEventKind::Discard] {
        for growth in [Growth::Recorded, Growth::TakenIn] {
            let cut = |log| {
                Store::closed_by_a_pr_record(Some(kind), MAX_INLINE_WORK_EVENTS + 5, growth, log)
            };
            let lost = cut(CloseLog::Gone);
            let before = close_of(&lost.item(SHARED));
            lost.pass_of("incremental");
            assert_eq!(close_of(&lost.item(SHARED)), before, "{kind:?}, {growth:?}");

            let kept = cut(CloseLog::Kept);
            kept.pass_of("incremental");
            let item = kept.item(SHARED);
            let accepted = item.current_terminal_event().unwrap();
            assert_eq!((accepted.kind, accepted.updated_at), (kind, at(5)));
            assert_eq!(item.discarded, kind == WorkEventKind::Discard);
        }
    }
}

/// Issue #9838: what was kept closed opens by an explicit Resume. After it,
/// neither engine nor another PR record of a finished host closes the Work.
/// Only a Discard that is still known is final, as before.
#[test]
fn a_resumed_work_stays_open_whatever_its_history_lost() {
    for total in TOTALS {
        for close in [None, Some(WorkEventKind::Done), Some(WorkEventKind::Discard)] {
            for log in [CloseLog::Kept, CloseLog::Gone] {
                for engine in ["incremental", "complete"] {
                    let mut store =
                        Store::closed_by_a_pr_record(close, total, Growth::Recorded, log);
                    store.pass_of(engine);
                    let discarded = store.item(SHARED).discarded;
                    assert!(!discarded || close == Some(WorkEventKind::Discard));
                    let mut resume = event("resume", WorkEventKind::Resume, SHARED, 500);
                    resume.status_category = Some(WorkspaceStatusCategory::Active);
                    store.record(std::slice::from_ref(&resume));
                    store.worktree("resumed", "work/resumed", &[&resume]);
                    let mut pr = event("next-pr", WorkEventKind::Pr, SHARED, 600);
                    pr.status_category = Some(WorkspaceStatusCategory::Done);
                    for arrived in [false, true] {
                        if arrived {
                            store.origin("finished", &[&pr]);
                        }
                        store.pass_of(engine);
                        assert_eq!(
                            store.item(SHARED).is_terminal(),
                            discarded,
                            "{total} events, {close:?}, log {log:?}, {engine}, arrived: {arrived}"
                        );
                    }
                }
            }
        }
    }
}

/// FR-015: other fold rules, or a complete engine that ran meanwhile, fold
/// every Work again without reading a source.
#[test]
fn other_rules_or_another_engine_fold_everything_again() {
    let mut store = Store::new();
    let kept = event("a1", WorkEventKind::Start, "work-a", 1);
    let gone = event("b1", WorkEventKind::Start, "work-b", 2);
    store.origin("main", &[&kept]);
    store.origin("gone", &[&gone]);
    store.pass();
    store.sources.remove("ref:gone");
    store.pass();
    let before = store.items();

    let report = store
        .discover()
        .publish(Some(&store.closes), "rules-2")
        .unwrap();
    assert_eq!((report.rebuilt, report.applied), (true, 0));
    let mut history = store.discover();
    history.ledger.fold_version = Some(RULES.into());
    history.publish(Some(&store.closes), RULES).unwrap();

    let mut without = load_workspace_work_items_from_path(&store.works)
        .unwrap()
        .unwrap();
    without.work_items.retain(|item| item.id != "work-b");
    save_workspace_work_items_projection_to_path(&store.works, &without).unwrap();
    let mut history = store.discover();
    history.observe_complete_engine("it ran".into());
    assert_eq!(
        history.publish(Some(&store.closes), RULES).unwrap().applied,
        1
    );
    assert_eq!(store.items(), before);
}

/// FR-019, AC-012: the Works of before are kept once, and two stores share
/// nothing.
#[test]
fn the_first_write_keeps_a_copy_and_a_second_writer_steps_aside() {
    let mut store = Store::new();
    let mut before = WorkItemsProjection::empty(at(0));
    before.apply_event(event("old", WorkEventKind::Start, "work-old", 0));
    save_workspace_work_items_projection_to_path(&store.works, &before).unwrap();
    let original = fs::read(&store.works).unwrap();
    store.origin("one", &[&event("a1", WorkEventKind::Start, "work-a", 1)]);

    let held = WorkHistory::open(&store.works).unwrap().unwrap();
    assert!(WorkHistory::open(&store.works).unwrap().is_none());
    let other = Store::new();
    assert!(WorkHistory::open(&other.works).unwrap().is_some());
    drop(held);

    store.pass();
    store.origin("one", &[&event("a2", WorkEventKind::Start, "work-c", 1)]);
    store.pass();
    let copy = store.works.with_file_name(DIR).join(BACKUP_DIR);
    assert_eq!(fs::read(copy.join("works.json")).unwrap(), original);
    assert_eq!(store.items().len(), 3);
    assert!(other.items().is_empty());
}

#[test]
fn entry_sets_compare_by_what_they_hold() {
    let ids = [0, 63, 64, 1_000];
    let set = ids.into_iter().collect::<EntrySet>();
    assert_eq!(set.iter().collect::<Vec<_>>(), ids);
    assert_eq!(
        set.difference(&EntrySet::first(64))
            .iter()
            .collect::<Vec<_>>(),
        [64, 1_000]
    );
    assert!(EntrySet::first(65).contains(64) && !EntrySet::first(65).contains(65));
    let emptied = set.difference(&set);
    assert!(emptied.is_empty());
    assert_eq!(emptied, EntrySet::default());
    let mut union = EntrySet::first(2);
    union.union(&set);
    assert_eq!(union.iter().collect::<Vec<_>>(), [0, 1, 63, 64, 1_000]);
}

/// FR-005: a shard's name and size name one event, unless two would fit.
#[test]
fn a_shard_is_known_by_its_name_and_size() {
    use sha2::{Digest, Sha256};
    let store = Store::new();
    let mut history = WorkHistory::open(&store.works).unwrap().unwrap();
    let first = event("a1", WorkEventKind::Start, "work-a", 1);
    let line = lines(&[&first]);
    let ids = history.add_content("one", Some(&line)).unwrap();
    let name: [u8; 32] = Sha256::digest("a1").into();
    let bytes = line.len() as u64;
    assert_eq!(history.shard(&name, bytes).unwrap(), Some(ids[0]));
    // Checked out with a Windows line end.
    assert_eq!(history.shard(&name, bytes + 1).unwrap(), Some(ids[0]));
    assert_eq!(history.shard(&name, bytes - 1).unwrap(), None);
    assert_eq!(history.shard(&name, bytes + 2).unwrap(), None);
    let twin = line.replace("Title", "Tilte");
    history.add_content("two", Some(&twin)).unwrap();
    assert_eq!(history.shard(&name, bytes).unwrap(), None);
    // One byte longer, it could also be the other one's Windows form.
    let store = Store::new();
    let mut history = WorkHistory::open(&store.works).unwrap().unwrap();
    history.add_content("one", Some(&line)).unwrap();
    let longer = line.replace("Title", "Titles");
    let longer = history.add_content("two", Some(&longer)).unwrap();
    assert_eq!(history.shard(&name, bytes).unwrap(), Some(ids[0]));
    assert_eq!(history.shard(&name, bytes + 1).unwrap(), None);
    assert_eq!(history.shard(&name, bytes + 2).unwrap(), Some(longer[0]));
}
