use std::path::PathBuf;

use gwt_config::WorkHistoryEngine::{self, Full, Incremental};
use gwt_core::workspace_projection::{load_workspace_work_items_from_path, WorkItem};

use super::super::{
    ingest_project_work_events,
    tests::{event_line, folded_work_items, init_repo, run, write_shard},
};
use super::*;

/// A repository, its store, and the engine its history is taken in with.
struct Project {
    temp: tempfile::TempDir,
    _home: gwt_core::test_support::ScopedGwtHome,
    repo: PathBuf,
}

impl Project {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        Self {
            _home: home,
            repo,
            temp,
        }
    }

    fn works(&self) -> PathBuf {
        self.temp.path().join("state/works.json")
    }

    fn pass_with(&self, engine: WorkHistoryEngine, works: &Path) -> WorkEventsIngestSummary {
        let state = works.with_file_name("work-events-intake.json");
        ingest_project_work_events(&self.repo, works, &state, None, engine)
    }

    fn pass(&self) -> WorkEventsIngestSummary {
        let summary = self.pass_with(Incremental, &self.works());
        assert_eq!(summary.load_error, None);
        summary
    }

    fn git(&self, args: &[&str]) {
        run(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(&self.repo));
    }

    /// Commit shards on a branch only `origin` keeps.
    fn origin_branch(&self, branch: &str, shards: &[(&str, &str)]) {
        self.origin_branch_of(branch, || {
            let write = |(id, work): &(&str, &str)| write_shard(&self.repo, id, work);
            shards.iter().map(write).collect()
        });
    }

    fn origin_branch_of(&self, branch: &str, shards: impl FnOnce() -> Vec<PathBuf>) {
        self.git(&["checkout", "-q", "-b", branch, "main"]);
        for shard in shards() {
            self.git(&["add", shard.to_str().unwrap()]);
        }
        self.git(&["commit", "-q", "-m", "events"]);
        self.git(&[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            "HEAD",
        ]);
        self.git(&["checkout", "-q", "main"]);
        self.git(&["branch", "-q", "-D", branch]);
    }

    fn worktree(&self, name: &str, branch: &str) -> PathBuf {
        let path = self.temp.path().join(name);
        run(gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-q", "-b", branch])
            .arg(&path)
            .current_dir(&self.repo));
        // Git and gwt report the long name of a short Windows temp path.
        dunce::canonicalize(path).expect("worktree path")
    }

    fn items(&self) -> Vec<WorkItem> {
        load_workspace_work_items_from_path(&self.works())
            .unwrap()
            .unwrap()
            .work_items
    }

    fn item(&self, id: &str) -> WorkItem {
        self.items().into_iter().find(|item| item.id == id).unwrap()
    }

    /// The complete engine's answer for the same checkout in an empty store.
    fn complete_answer(&self) -> serde_json::Value {
        let works = self.temp.path().join("complete/works.json");
        let _ = std::fs::remove_dir_all(works.parent().unwrap());
        assert!(self.pass_with(Full, &works).projection_rebuilt);
        without_copies(folded_work_items(&works))
    }

    fn answer(&self) -> serde_json::Value {
        without_copies(folded_work_items(&self.works()))
    }
}

/// Identical copies of one event are not compared (FR-011).
fn without_copies(mut items: serde_json::Value) -> serde_json::Value {
    let items_list = items.as_array_mut().unwrap();
    for item in items_list.iter_mut() {
        item.as_object_mut()
            .unwrap()
            .remove("duplicate_event_containers");
    }
    items_list.sort_by_key(|item| item["id"].to_string());
    items
}

fn portable_line(id: &str, work: &str, branch: &str) -> String {
    let line = event_line(id, work, "Portable", "2026-09-15T01:00:00Z");
    line.replacen(
        '{',
        &format!("{{\"execution_container\":{{\"branch\":\"{branch}\",\"worktree_path\":\".\"}},"),
        1,
    )
}

fn write_shard_line(worktree: &Path, id: &str, line: &str) -> PathBuf {
    let shard = write_shard(worktree, id, "placeholder");
    std::fs::write(&shard, format!("{line}\n")).unwrap();
    shard
}

#[test]
fn worktrees_and_refs_fold_like_the_complete_engine_and_then_cost_nothing() {
    let project = Project::new();
    write_shard(&project.repo, "evt-main", "work-main");
    std::fs::write(
        project.repo.join(EVENTS_TREE_PATH),
        [("evt-old-1", "work-old"), ("evt-old-2", "work-main")]
            .map(|(id, work)| event_line(id, work, "Legacy", "2026-08-01T00:00:00Z") + "\n")
            .concat(),
    )
    .unwrap();
    let linked = project.worktree("linked", "work/linked");
    write_shard_line(
        &linked,
        "evt-linked",
        &portable_line("evt-linked", "work-linked", "work/linked"),
    );
    project.origin_branch(
        "work/far",
        &[("evt-far", "work-far"), ("evt-main", "work-main")],
    );
    std::fs::create_dir_all(project.repo.join(EVENTS_TREE_DIR)).unwrap();
    write_shard(&project.repo, "evt-main", "work-main");

    let first = project.pass();
    assert!(first.projection_rebuilt, "{first:?}");
    assert_eq!(project.answer(), project.complete_answer());
    assert_eq!(
        project.item("work-linked").execution_containers[0].worktree_path,
        Some(linked.clone())
    );

    let works = std::fs::read(project.works()).unwrap();
    let settled = project.pass();
    assert_eq!(settled.sources_ingested, 0, "{settled:?}");
    assert_eq!((settled.changed(), settled.state_bytes_written), (false, 0));
    assert_eq!(std::fs::read(project.works()).unwrap(), works);

    write_shard(&linked, "evt-added", "work-added");
    let added = project.pass();
    assert_eq!((added.sources_ingested, added.events_applied), (1, 1));
    assert_eq!(added.rebuild_trigger, None);
    assert_eq!(project.answer(), project.complete_answer());
}

/// Issue #9838: another host finished its Work and then recorded the PR. Read
/// from `origin`, by either engine, the record links the PR to the Work that
/// runs here and leaves it running, also with what it waits for (#9839).
#[test]
fn a_pr_record_of_a_finished_host_leaves_the_work_of_this_one_running() {
    use gwt_core::workspace_projection::{WorkEvent, WorkEventKind, WorkspaceStatusCategory};

    const WAITING: &str = "The check waits for its turn";
    for engine in [Incremental, Full] {
        let project = Project::new();
        write_shard(&project.repo, "evt-main", "work-main");
        let mine = project.worktree("mine", "work/shared");
        let line = |id: &str, at: &str, change: &dyn Fn(&mut WorkEvent)| {
            let mut event: WorkEvent =
                serde_json::from_str(&portable_line(id, "work-shared", "work/shared")).unwrap();
            event.updated_at = at.parse().unwrap();
            change(&mut event);
            serde_json::to_string(&event).unwrap()
        };
        let started = line("evt-start", "2026-09-15T01:00:00Z", &|event| {
            event.kind = WorkEventKind::Start;
        });
        write_shard_line(&mine, "evt-start", &started);
        let waiting = line("evt-waiting", "2026-09-15T02:00:00Z", &|event| {
            event.status_category = Some(WorkspaceStatusCategory::Active);
            event.summary = Some(WAITING.into());
        });
        write_shard_line(&mine, "evt-waiting", &waiting);
        let pass = || {
            let summary = project.pass_with(engine, &project.works());
            assert_eq!(summary.load_error, None, "{engine:?}");
        };
        pass();
        let before = project.item("work-shared");
        assert_eq!(before.status_category, WorkspaceStatusCategory::Active);

        let recorded = line("evt-pr", "2026-09-15T03:00:00Z", &|event| {
            event.kind = WorkEventKind::Pr;
            event.status_category = Some(WorkspaceStatusCategory::Done);
            event.title = None;
            let container = event.execution_container.as_mut().unwrap();
            container.pr_number = Some(8852);
            container.pr_url = Some("https://example.test/pull/8852".into());
            container.pr_state = Some("OPEN".into());
        });
        // The close the other host wrote next to it is ignored as well.
        let closed = line("evt-done", "2026-09-15T02:30:00Z", &|event| {
            event.kind = WorkEventKind::Done;
            event.status_category = Some(WorkspaceStatusCategory::Done);
        });
        let mut shard = PathBuf::new();
        project.origin_branch_of("work/other-host", || {
            shard = write_shard_line(&project.repo, "evt-pr", &recorded);
            let start = write_shard_line(&project.repo, "evt-start", &started);
            let done = write_shard_line(&project.repo, "evt-done", &closed);
            vec![shard.clone(), start, done]
        });
        pass();

        let work = project.item("work-shared");
        assert!(
            work.events.iter().any(|event| event.id == "evt-pr"),
            "{engine:?} took the record in"
        );
        assert_eq!(
            work.status_category,
            WorkspaceStatusCategory::Active,
            "{engine:?}"
        );
        assert_eq!(work.completed_at, None, "{engine:?}");
        assert_eq!(work.words_for_now(), Some(WAITING), "{engine:?}");
        let [container] = work.execution_containers.as_slice() else {
            panic!("{engine:?}: one container: {:?}", work.execution_containers);
        };
        assert_eq!(container.worktree_path.as_ref(), Some(&mine), "{engine:?}");
        assert_eq!(container.pr_number, Some(8852), "{engine:?}");
        assert_eq!(container.pr_state.as_deref(), Some("OPEN"), "{engine:?}");

        // AC-3: the record stays as the other host wrote it.
        let object = format!(
            "refs/remotes/origin/work/other-host:{}",
            shard.strip_prefix(&project.repo).unwrap().display()
        );
        let kept = gwt_core::process::hidden_command("git")
            .args(["show", &object.replace('\\', "/")])
            .current_dir(&project.repo)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(kept.stdout).unwrap().trim_end(),
            recorded,
            "{engine:?}"
        );
    }
}

/// AC-005, FR-014: a branch that vanished, or was rewritten, takes no history
/// along and asks for no rebuild.
#[test]
fn a_vanished_or_rewritten_branch_keeps_its_history() {
    let project = Project::new();
    write_shard(&project.repo, "evt-main", "work-main");
    project.origin_branch("work/one", &[("evt-one", "work-one")]);
    project.origin_branch("work/two", &[("evt-two", "work-two")]);
    project.pass();
    let before = project.answer();

    project.git(&["update-ref", "-d", "refs/remotes/origin/work/one"]);
    project.git(&["update-ref", "refs/remotes/origin/work/two", "main"]);
    let summary = project.pass();
    assert_eq!((summary.changed(), summary.rebuild_trigger), (false, None));
    assert_eq!(project.answer(), before);
}

/// AC-006, FR-013: only where a Work can be found follows the worktrees.
#[test]
fn a_worktree_that_left_the_branch_leaves_the_work() {
    let project = Project::new();
    let linked = project.worktree("linked", "work/linked");
    write_shard_line(
        &linked,
        "evt-linked",
        &portable_line("evt-linked", "work-linked", "work/linked"),
    );
    let path = |project: &Project| {
        project.item("work-linked").execution_containers[0]
            .worktree_path
            .clone()
    };
    project.pass();
    assert_eq!(path(&project), Some(linked.clone()));

    run(gwt_core::process::hidden_command("git")
        .args(["checkout", "-q", "-b", "work/elsewhere"])
        .current_dir(&linked));
    assert_eq!(project.pass().rebuild_trigger, None);
    assert_eq!(path(&project), None);

    run(gwt_core::process::hidden_command("git")
        .args(["checkout", "-q", "work/linked"])
        .current_dir(&linked));
    project.pass();
    assert_eq!(path(&project), Some(linked.clone()));

    project.git(&["worktree", "remove", "--force", linked.to_str().unwrap()]);
    assert_eq!(project.pass().rebuild_trigger, None);
    assert_eq!(path(&project), None);
    assert_eq!(project.item("work-linked").events.len(), 1);
}

/// AC-013, Issue #8302: an event that recovery moved away before any pass
/// read it is in the history, once, under the branch it names.
#[test]
fn an_event_moved_away_by_recovery_is_in_the_history_once() {
    let project = Project::new();
    // The worktrees of one origin share the place of the moved events.
    project.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    write_shard(&project.repo, "evt-main", "work-main");
    let linked = project.worktree("linked", "work/linked");
    // Recovery moves only what gwt itself wrote, byte for byte.
    let line = |id| {
        let event = serde_json::from_str(&portable_line(id, "work-linked", "work/linked")).unwrap();
        let bytes =
            gwt_core::workspace_projection::canonical_workspace_work_event_bytes(&event, &linked)
                .unwrap();
        String::from_utf8(bytes).unwrap().trim_end().to_string()
    };
    write_shard_line(&linked, "evt-read", &line("evt-read"));
    project.pass();
    write_shard_line(&linked, "evt-unread", &line("evt-unread"));
    let moved =
        crate::cli::verification_record::archive_untracked_work_events_for_recovery(&linked);
    assert_eq!(moved.unwrap(), 2);

    let events = |project: &Project| {
        let mut ids: Vec<_> = project
            .item("work-linked")
            .events
            .iter()
            .map(|event| event.id.clone())
            .collect();
        ids.sort();
        ids
    };
    let summary = project.pass();
    assert_eq!(summary.rebuild_trigger, None);
    assert_eq!(events(&project), ["evt-read", "evt-unread"]);
    let containers = project.item("work-linked").execution_containers;
    assert_eq!(containers[0].branch.as_deref(), Some("work/linked"));

    let works = std::fs::read(project.works()).unwrap();
    let settled = project.pass();
    assert_eq!((settled.sources_ingested, settled.changed()), (0, false));
    assert_eq!(std::fs::read(project.works()).unwrap(), works);
}

/// FR-016: Works nobody can read come back from the sources, and what only
/// the corpus still holds comes back with them.
#[test]
fn unreadable_works_are_recovered_with_the_history_of_vanished_branches() {
    let project = Project::new();
    write_shard(&project.repo, "evt-main", "work-main");
    project.origin_branch("work/one", &[("evt-one", "work-one")]);
    project.pass();
    let before = project.answer();
    project.git(&["update-ref", "-d", "refs/remotes/origin/work/one"]);
    project.pass();

    std::fs::write(project.works(), "{ not json").unwrap();
    let summary = project.pass();
    assert!(summary.projection_rebuilt, "{summary:?}");
    assert_eq!(project.answer(), before);

    std::fs::remove_file(project.works()).unwrap();
    assert!(project.pass().projection_rebuilt);
    assert_eq!(project.answer(), before);
}

/// AC-011: the engine can be set back and forth without losing a Work.
#[test]
fn the_engine_can_be_switched_back_and_forth() {
    let project = Project::new();
    write_shard(&project.repo, "evt-main", "work-main");
    project.origin_branch("work/one", &[("evt-one", "work-one")]);
    let full = project.pass_with(Full, &project.works());
    assert!(full.projection_rebuilt);
    let complete = project.answer();

    assert_eq!(project.pass().events_applied, 0);
    assert_eq!(project.answer(), complete);
    write_shard(&project.repo, "evt-new", "work-new");
    project.git(&["update-ref", "-d", "refs/remotes/origin/work/one"]);
    project.pass();
    let incremental = project.answer();
    assert_eq!(project.items().len(), 3);

    // The complete engine folds what its sources hold; going back brings the
    // vanished branch's Work back.
    assert_eq!(project.pass_with(Full, &project.works()).load_error, None);
    assert!(project.items().iter().any(|item| item.id == "work-new"));
    project.pass();
    assert_eq!(project.answer(), incremental);
}

/// AC-009, FR-006: what one source holds that nobody can read hides neither
/// its own readable events nor another source's.
#[cfg(unix)]
#[test]
fn an_unreadable_source_does_not_hold_back_the_others() {
    let project = Project::new();
    write_shard(&project.repo, "evt-main", "work-main");
    let broken = write_shard(&project.repo, "evt-broken", "work-broken");
    std::fs::write(broken, "{ not json\n").unwrap();
    project.origin_branch("work/one", &[("evt-one", "work-one")]);

    // A ref whose event store is not made of regular files.
    project.git(&["checkout", "-q", "-b", "work/links", "main"]);
    let link = project.repo.join(EVENTS_TREE_DIR).join("link.jsonl");
    std::os::unix::fs::symlink("nowhere", &link).unwrap();
    project.git(&["add", ".gwt/work/events/link.jsonl"]);
    project.git(&["commit", "-q", "-m", "link"]);
    project.git(&["update-ref", "refs/remotes/origin/work/links", "HEAD"]);
    project.git(&["checkout", "-q", "main"]);
    project.origin_branch("work/two", &[("evt-two", "work-two")]);

    project.pass();
    let mut works = project
        .items()
        .into_iter()
        .map(|item| item.id)
        .collect::<Vec<_>>();
    works.sort();
    assert_eq!(works, ["work-main", "work-one", "work-two"]);
}

/// A Current nobody can read stops the pass before anything is written.
#[test]
fn an_unreadable_current_stops_the_pass() {
    let project = Project::new();
    write_shard(&project.repo, "evt-main", "work-main");
    std::fs::create_dir_all(project.works().parent().unwrap()).unwrap();
    std::fs::write(project.works().with_file_name("current.json"), "{ not json").unwrap();
    let summary = project.pass_with(Incremental, &project.works());
    assert!(summary.load_error.is_some());
    assert!(!project.works().exists());
}

impl Project {
    /// A pass that stops at the first check after it read something new.
    fn short_pass(&self) -> WorkEventsIngestSummary {
        let works = self.works();
        let state = works.with_file_name("work-events-intake.json");
        match ingest(&self.repo, &works, &state, None, Duration::ZERO).unwrap() {
            Outcome::Done(summary) => summary,
            Outcome::NeedsRecovery => panic!("the Works need no recovery"),
        }
    }
}

/// Check a shard out the way Git does with Windows line ends.
fn windows_line_end(shard: &Path) {
    let text = std::fs::read_to_string(shard).unwrap();
    std::fs::write(shard, text.replace('\n', "\r\n")).unwrap();
}

/// FR-005b, AC-015: a pass reads until its limit, publishes, and the next one goes on
/// where it stopped, until the outcome is that of one long pass.
#[test]
fn a_pass_that_reaches_its_limit_publishes_and_the_next_one_goes_on() {
    let project = Project::new();
    project.origin_branch("other", &[("evt-ref", "work-ref")]);
    for name in ["one", "two"] {
        let worktree = project.worktree(name, name);
        for event in 0..3 {
            write_shard(
                &worktree,
                &format!("evt-{name}-{event}"),
                &format!("work-{name}-{event}"),
            );
        }
    }

    let first = project.short_pass();
    assert!(first.unfinished);
    let mut seen = project.items().len();
    assert_eq!(seen, 1, "what the refs hold is there at once");

    let mut passes = 1;
    while project.short_pass().unfinished {
        passes += 1;
        let now = project.items().len();
        assert!(now >= seen, "nothing taken in is lost on the way");
        seen = now;
        assert!(passes < 20, "every pass gets further");
    }

    assert!(passes > 4, "a worktree with much to read takes several");
    assert_eq!(project.items().len(), 7);
    assert_eq!(project.answer(), project.complete_answer());
    let settled = project.pass();
    assert_eq!((settled.sources_ingested, settled.unfinished), (0, false));
    assert_eq!(settled.state_bytes_written, 0);
}

/// A worktree a short pass did not get to keeps what it held.
#[test]
fn a_worktree_beyond_the_limit_is_not_a_vanished_one() {
    let project = Project::new();
    let one = project.worktree("one", "one");
    let two = project.worktree("two", "two");
    write_shard_line(
        &one,
        "evt-one",
        &portable_line("evt-one", "work-one", "one"),
    );
    write_shard_line(
        &two,
        "evt-two",
        &portable_line("evt-two", "work-two", "two"),
    );
    project.pass();
    let before = project.item("work-two");
    assert!(before
        .execution_containers
        .iter()
        .any(|container| { container.worktree_path.as_deref() == Some(two.as_path()) }));

    write_shard(&project.repo, "evt-new-1", "work-new-1");
    write_shard(&project.repo, "evt-new-2", "work-new-2");
    assert!(project.short_pass().unfinished);

    assert_eq!(project.item("work-two"), before);
}

/// FR-005, AC-014: Windows checks the same events out with another line end. They are
/// known by their names, so no worktree's files are opened.
#[test]
fn a_checkout_with_windows_line_ends_is_not_read_again() {
    let project = Project::new();
    let events = [("evt-1", "work-1"), ("evt-2", "work-2")];
    project.origin_branch("other", &events);
    for name in ["one", "two"] {
        let worktree = project.worktree(name, name);
        for (event, work) in events {
            windows_line_end(&write_shard(&worktree, event, work));
        }
    }

    let decodes = || super::super::WORK_EVENT_SHARD_DECODES.with(std::cell::Cell::get);
    let before = decodes();
    project.pass();

    assert_eq!(decodes() - before, events.len(), "only the ref's blobs");
    assert_eq!(project.items().len(), 2);
    assert_eq!(project.answer(), project.complete_answer());
}

/// FR-005e, AC-018: a new worktree holds every event of its commit, tens of
/// thousands of files that only Git wrote. The disk is asked about the others.
#[cfg(unix)]
#[test]
fn a_new_worktree_is_asked_only_for_the_events_its_commit_does_not_hold() {
    let project = Project::new();
    project.origin_branch_of("other", || {
        let ours = portable_line("evt-2", "work-2", "one");
        vec![
            write_shard(&project.repo, "evt-1", "work-1"),
            write_shard_line(&project.repo, "evt-2", &ours),
        ]
    });
    // Another version of an event that is known by now.
    project.origin_branch_of("fork", || {
        let other = event_line("evt-1", "work-1", "Fork", "2026-09-15T01:00:00Z");
        vec![
            write_shard_line(&project.repo, "evt-1", &other),
            write_shard(&project.repo, "evt-3", "work-3"),
        ]
    });
    let checkout = |name: &str, branch: &str| {
        let path = project.temp.path().join(name);
        project.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            name,
            path.to_str().unwrap(),
            branch,
        ]);
        dunce::canonicalize(path).unwrap()
    };
    let stats = |pass: &dyn Fn() -> WorkEventsIngestSummary| {
        let count = || super::super::WORK_EVENT_SHARD_STATS.with(std::cell::Cell::get);
        let before = count();
        pass();
        count() - before
    };
    let pass = || project.pass();

    let one = checkout("one", "origin/other");
    write_shard(&one, "evt-own", "work-own");
    // `evt-1` could be either version, and Git does not know `evt-own`.
    // `git status` puts a new index in place, and changes no file.
    let status = one.clone();
    BEFORE_LISTING.set(Some(Box::new(move || {
        run(gwt_core::process::hidden_command("git")
            .args(["update-index", "--force-write-index"])
            .current_dir(status));
    })));
    assert_eq!(stats(&pass), 2);
    // Nothing of that was kept while the directories did not stand still, and
    // the next passes are spared the same files too.
    assert!(stats(&pass) <= 2);
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    assert!(stats(&pass) <= 2);
    assert_eq!(stats(&pass), 0);
    assert_eq!(project.items().len(), 4);
    assert!(project
        .item("work-2")
        .execution_containers
        .iter()
        .any(|container| container.worktree_path.as_deref() == Some(one.as_path())));
    assert_eq!(project.answer(), project.complete_answer());

    // The rest of the bucket is still known when one event is added to it.
    write_shard(&one, "evt-later", "work-later");
    pass();
    assert_eq!(project.answer(), project.complete_answer());

    // A version that comes to be known later puts the name in doubt again.
    project.origin_branch("late", &[("evt-2", "work-2")]);
    write_shard(&one, "evt-last", "work-last");
    pass();
    assert_eq!(project.answer(), project.complete_answer());

    checkout("two", "origin/fork");
    pass();
    assert_eq!(project.answer(), project.complete_answer());
}

/// FR-005e, AC-018: Git writes another version of an event under the same name
/// when the checkout moves, after a pass or in the middle of the first one.
#[cfg(unix)]
#[test]
fn a_checkout_that_moves_is_looked_at_again() {
    const MOVES: [&[&str]; 5] = [
        &["checkout", "-q", "--detach", "next"],
        &["pull", "-q", "--ff-only", ".", "next"],
        &["reset", "-q", "--hard", "next"],
        &["rebase", "-q", "next"],
        &["checkout", "-q", "next", "--", ".gwt/work/events"],
    ];
    for (moved, during) in MOVES.map(|moved| [(moved, false), (moved, true)]).concat() {
        let project = Project::new();
        project.origin_branch("other", &[("evt-1", "work-1"), ("evt-2", "work-2")]);
        project.git(&["checkout", "-q", "-b", "next", "origin/other"]);
        let line = event_line("evt-2", "work-2", "Rewritten", "2026-09-15T01:00:00Z");
        write_shard_line(&project.repo, "evt-2", &line);
        project.git(&["commit", "-q", "-a", "-m", "another version"]);
        project.git(&["checkout", "-q", "main"]);
        let worktree = project.temp.path().join("one");
        let path = worktree.to_str().unwrap();
        project.git(&["worktree", "add", "-q", "-b", "one", path, "origin/other"]);
        if moved[0] == "rebase" {
            let git = ["-C", path, "commit", "-q", "--allow-empty", "-m", "own"];
            project.git(&git);
        }

        let move_it = move || {
            run(gwt_core::process::hidden_command("git")
                .args(moved)
                .current_dir(&worktree));
        };
        if during {
            BEFORE_LISTING.set(Some(Box::new(move_it)));
            project.pass();
            assert!(BEFORE_LISTING.take().is_none());
        } else {
            project.pass();
            move_it();
            project.pass();
        }
        let mut history = WorkHistory::open(&project.works()).unwrap().unwrap();
        assert_eq!(
            history.event_count().unwrap(),
            3,
            "both versions of evt-2: {moved:?}, in the middle of a pass: {during}"
        );
        drop(history);
        assert_eq!(project.answer(), project.complete_answer());
    }
}

/// FR-005b: two versions of one event cannot be told apart by name and size,
/// so every pass opens those files again. That must not use its time up.
#[test]
fn files_that_are_opened_every_time_do_not_hold_the_passes_up() {
    let project = Project::new();
    for (name, title) in [("one", "Title A"), ("two", "Title B")] {
        let worktree = project.worktree(name, name);
        for event in 0..3 {
            let id = format!("evt-{event}");
            let line = event_line(&id, "work", title, "2026-09-15T01:00:00Z");
            write_shard_line(&worktree, &id, &line);
        }
    }

    let mut passes = 1;
    while project.short_pass().unfinished {
        passes += 1;
        assert!(passes < 20, "every pass gets further");
    }

    assert_eq!(project.answer(), project.complete_answer());
}

/// AC-017: somebody works in the first checkout all the time. The round still
/// reaches the others, and ends.
#[test]
fn a_busy_first_checkout_neither_hides_the_others_nor_keeps_the_round_going() {
    let project = Project::new();
    for name in ["one", "two", "three"] {
        let worktree = project.worktree(name, name);
        write_shard(&worktree, &format!("evt-{name}"), &format!("work-{name}"));
    }

    let mut passes = 0;
    loop {
        write_shard(
            &project.repo,
            &format!("evt-busy-{passes}"),
            &format!("work-busy-{passes}"),
        );
        passes += 1;
        if !project.short_pass().unfinished {
            break;
        }
        assert!(passes < 12, "the round ends");
    }
    for name in ["one", "two", "three"] {
        project.item(&format!("work-{name}"));
    }

    while project.short_pass().unfinished {}
    assert_eq!(
        project.items().len(),
        3 + passes,
        "the next round has it all"
    );
    assert_eq!(project.answer(), project.complete_answer());
}

/// A history that was lost in the middle of a round is made again from every
/// worktree, also from those the round was through with.
#[test]
fn a_history_lost_during_a_round_is_made_again_from_all_worktrees() {
    let project = Project::new();
    for name in ["one", "two", "three"] {
        let worktree = project.worktree(name, name);
        write_shard(&worktree, &format!("evt-{name}"), &format!("work-{name}"));
    }
    assert!(project.short_pass().unfinished);
    assert!(project.short_pass().unfinished);
    std::fs::remove_dir_all(project.works().parent().unwrap()).unwrap();

    while project.short_pass().unfinished {}

    assert_eq!(project.items().len(), 3);
    assert_eq!(project.answer(), project.complete_answer());
}

/// AC-016: the project folder can be reached through a link: Windows people keep
/// their workspace on another drive behind a junction. Nothing beyond the
/// event store is looked at, wherever the links in a worktree lead.
#[test]
fn a_project_behind_a_directory_link_is_taken_in_once() {
    let project = Project::new();
    let worktree = project.worktree("one", "one");
    write_shard(&worktree, "evt-1", "work-1");
    let link = project.temp.path().join("linked");
    link_dir(project.temp.path(), &link);
    // A loop inside the worktree.
    link_dir(&worktree, &worktree.join("again"));

    let works = project.works();
    let state = works.with_file_name("work-events-intake.json");
    let linked = ingest_project_work_events(&link.join("repo"), &works, &state, None, Incremental);
    assert_eq!((&linked.load_error, linked.unfinished), (&None, false));

    assert_eq!(project.items().len(), 1);
    assert_eq!(
        project.pass().sources_ingested,
        0,
        "the same project by its other name holds nothing new"
    );
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// A junction, which needs no privilege, as people make it.
#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) {
    run(gwt_core::process::hidden_command("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target));
}

/// FR-005f, AC-019: a store that stood still under the watch is not looked at,
/// and whatever moved, is new, or is not vouched for is.
#[test]
fn a_store_that_stood_still_under_the_watch_is_not_looked_at() {
    let project = Project::new();
    let one = project.worktree("one", "work/one");
    let two = project.worktree("two", "work/two");
    write_shard(&one, "evt-1", "work-1");
    let of_two = portable_line("evt-2", "work-2", "work/two");
    write_shard_line(&two, "evt-2", &of_two);
    let empty = project.worktree("empty", "work/empty");
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);

    let watch = StoreWatch::begin(&project.repo);
    let mut watched = vec![one.clone(), two.clone(), empty.clone()];
    watch.cover(&watched, &watched);
    let moved = |path: &Path| {
        let kind = notify::EventKind::Create(notify::event::CreateKind::Any);
        watch.note(&Ok(notify::Event::new(kind).add_path(path.into())), true);
    };
    let ids = || {
        let mut ids: Vec<_> = project.items().into_iter().map(|item| item.id).collect();
        ids.sort();
        ids
    };
    project.pass();
    assert_eq!(ids(), ["work-1", "work-2"]);

    // Untold on purpose: a pass that sees none of it did not look.
    let shards = [
        write_shard(&one, "evt-3", "work-3"),
        write_shard(&two, "evt-4", "work-4"),
        write_shard(&empty, "evt-5", "work-5"),
    ];
    assert_eq!(project.pass().sources_ingested, 0);
    assert_eq!(ids(), ["work-1", "work-2"]);

    // A new worktree is taken in, and still no other is looked at.
    let new = project.worktree("new", "work/new");
    write_shard(&new, "evt-6", "work-6");
    assert_eq!(project.pass().sources_ingested, 1);
    assert_eq!(ids(), ["work-1", "work-2", "work-6"]);

    // Its own work, or a folder that came whole with what it holds.
    moved(&shards[0]);
    project.pass();
    assert_eq!(ids(), ["work-1", "work-2", "work-3", "work-6"]);
    moved(&empty.join(".gwt"));
    project.pass();
    assert_eq!(ids(), ["work-1", "work-2", "work-3", "work-5", "work-6"]);

    // A worktree that left the branch leaves the work, without a look at it.
    let place = || {
        let containers = project.item("work-2").execution_containers;
        containers[0].worktree_path.clone()
    };
    assert_eq!(place(), Some(two.clone()));
    run(gwt_core::process::hidden_command("git")
        .args(["checkout", "-q", "-b", "work/elsewhere"])
        .current_dir(&two));
    project.pass();
    assert_eq!(place(), None);
    assert!(!ids().contains(&"work-4".to_owned()));

    // A new worktree is spared too once it was looked at under the watch.
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    watched.push(new.clone());
    watch.cover(std::slice::from_ref(&new), &watched);
    project.pass();
    let shard = write_shard(&new, "evt-7", "work-7");
    project.pass();
    assert!(!ids().contains(&"work-7".to_owned()));
    moved(&shard);
    project.pass();
    assert!(ids().contains(&"work-7".to_owned()));

    // A worktree that is gone is given up, whatever was found in it.
    project.git(&["worktree", "remove", "--force", empty.to_str().unwrap()]);
    let summary = project.pass();
    assert_eq!(summary.load_error, None);
    assert!(!ids().contains(&"work-4".to_owned()));

    // Nobody watches any more, so every store is looked at.
    watch.end();
    project.pass();
    assert!(ids().contains(&"work-4".to_owned()));
    // The history keeps the work of a worktree that is gone.
    let mut answer = project.answer();
    let works = answer.as_array_mut().unwrap();
    works.retain(|item| item["id"] != "work-5");
    assert_eq!(answer, project.complete_answer());
}

/// AC-019: what a pass found counts only for the history that holds it.
#[test]
fn a_lost_history_is_taken_in_again_from_stores_that_stood_still() {
    let project = Project::new();
    let one = project.worktree("one", "work/one");
    write_shard(&one, "evt-1", "work-1");
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    let watch = StoreWatch::begin(&project.repo);
    watch.cover(std::slice::from_ref(&one), std::slice::from_ref(&one));
    project.pass();
    assert_eq!(project.pass().sources_ingested, 0);
    std::fs::remove_dir_all(project.temp.path().join("state")).unwrap();
    project.pass();
    assert_eq!(project.item("work-1").id, "work-1");
    assert_eq!(project.answer(), project.complete_answer());
}

/// FR-005h, AC-021: an event in one bucket has only that bucket matched again,
/// and the answer is the one of the complete engine all the same.
#[test]
fn only_the_bucket_that_moved_is_matched_again() {
    let settle = || std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    let project = Project::new();
    let one = project.worktree("one", "work/one");
    let bucket_of = |shard: &Path| shard.parent().unwrap().to_path_buf();
    let mut buckets = HashSet::new();
    for number in 0..40 {
        let shard = write_shard(&one, &format!("evt-{number}"), &format!("work-{number}"));
        buckets.insert(bucket_of(&shard));
    }
    assert!(buckets.len() > 20);
    let matched = |project: &Project| {
        MATCHED_SHARDS.set(0);
        project.pass();
        MATCHED_SHARDS.get()
    };
    settle();
    assert_eq!(matched(&project), 40);
    // Each was opened, and is found by its name from now on.
    write_shard(&one, "evt-a", "work-a");
    assert_eq!(matched(&project), 41);
    settle();
    let shard = write_shard(&one, "evt-b", "work-b");
    let beside = std::fs::read_dir(bucket_of(&shard)).unwrap().count();
    // The bucket of `evt-a` had not come to rest, or its file was new.
    let of_a = matched(&project) - beside;
    assert!(of_a < 10, "{of_a}");
    assert_eq!(project.answer(), project.complete_answer());

    // Another history gives its events other numbers.
    std::fs::remove_dir_all(project.temp.path().join("state")).unwrap();
    let two = project.worktree("a-worktree-before", "work/two");
    write_shard(&two, "evt-0-first", "work-0-first");
    assert!(matched(&project) >= 42);
    assert_eq!(project.answer(), project.complete_answer());
}

/// FR-005h: a name and a size settle what a file holds only until another event
/// of that name and size is known.
#[test]
fn a_bucket_is_matched_again_when_one_of_its_names_means_two_events() {
    let project = Project::new();
    let line = |work: &str| portable_line("evt-x", work, "work/two");
    write_shard_line(
        &project.worktree("one", "work/one"),
        "evt-x",
        &line("work-a"),
    );
    project.pass();
    let two = project.worktree("two", "work/two");
    write_shard_line(&two, "evt-x", &line("work-b"));
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    project.pass();
    assert!(project.items().iter().all(|item| item.id != "work-b"));

    project.origin_branch_of("work/far", || {
        vec![write_shard_line(&project.repo, "evt-x", &line("work-b"))]
    });
    project.pass();
    write_shard(&two, "evt-y", "work-y");
    project.pass();
    assert_eq!(project.answer(), project.complete_answer());
}

/// FR-005h: a sidecar waits until its store stands still, and a gwt that ends
/// before finds everything with the one that is there.
#[test]
fn a_sidecar_is_written_when_its_store_came_to_rest() {
    let settle = || std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    let project = Project::new();
    let one = project.worktree("one", "work/one");
    write_shard(&one, "evt-1", "work-1");
    settle();
    let watch = StoreWatch::begin(&project.repo);
    watch.cover(std::slice::from_ref(&one), std::slice::from_ref(&one));
    let written = || {
        let scans = project
            .works()
            .with_file_name("work-history/worktree-scans");
        let mut files: Vec<_> = std::fs::read_dir(scans)
            .unwrap()
            .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
            .filter(|file| file.contains("group"))
            .collect();
        assert_eq!(files.len(), 1);
        files.remove(0)
    };
    let another = |id: &str, work: &str| {
        let shard = write_shard(&one, id, work);
        settle();
        let kind = notify::EventKind::Create(notify::event::CreateKind::File);
        watch.note(&Ok(notify::Event::new(kind).add_path(shard)), true);
    };
    project.pass();
    let first = written();
    another("evt-2", "work-2");
    assert_eq!(project.pass().sources_ingested, 1);
    another("evt-3", "work-3");
    assert_eq!(project.pass().sources_ingested, 1);
    assert_eq!(written(), first, "something happens in the store");
    project.pass();
    let second = written();
    assert_ne!(second, first, "it came to rest");
    project.pass();
    assert_eq!(written(), second);

    another("evt-4", "work-4");
    project.pass();
    // As a gwt that ends here.
    for (_, sidecar) in unsaved().drain() {
        sidecar.forget();
    }
    watch.end();
    assert_eq!(written(), second);
    project.pass();
    assert_ne!(written(), second);
    assert_eq!(project.pass().sources_ingested, 0);
    assert_eq!(project.answer(), project.complete_answer());
}

/// macOS is asked for all buckets of a store in one go, and says what each of
/// them says on its own (FR-005g).
#[test]
fn the_buckets_of_a_store_are_the_same_however_they_are_asked() {
    use super::super::{buckets_stand_as, settled_buckets, shard_buckets_digest};

    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("events");
    let both = |expected: Option<usize>| {
        let buckets = settled_buckets(&store);
        #[cfg(target_os = "macos")]
        assert!(buckets == super::super::settled_buckets_in_one_go(&store));
        assert_eq!(buckets.as_ref().map(|buckets| buckets.len()), expected);
        let digest = buckets.map(|buckets| shard_buckets_digest(&buckets));
        assert!(digest.is_none_or(|digest| buckets_stand_as(&digest, &store)));
    };
    both(None);
    for bucket in 0..256 {
        std::fs::create_dir_all(store.join(format!("{bucket:02x}"))).unwrap();
    }
    for shard in 0..300 {
        std::fs::write(store.join("0a").join(format!("{shard}.jsonl")), "{}\n").unwrap();
    }
    both(None);
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    both(Some(256));
    std::fs::write(store.join("出来事 'の' 控え.txt"), "").unwrap();
    both(Some(256));
    let before = shard_buckets_digest(&settled_buckets(&store).unwrap());
    std::fs::remove_dir(store.join("ff")).unwrap();
    both(Some(255));
    assert!(!buckets_stand_as(&before, &store));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("0a", store.join("ff")).unwrap();
        both(None);
        std::fs::remove_file(store.join("ff")).unwrap();
        both(Some(255));
    }
    // One bucket moved. Unix tells even when its time is set back.
    let before = shard_buckets_digest(&settled_buckets(&store).unwrap());
    let moved = store.join("0a");
    #[cfg(unix)]
    let time = std::fs::metadata(&moved).unwrap().modified().unwrap();
    std::fs::write(moved.join("new.jsonl"), "{}\n").unwrap();
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    both(Some(255));
    assert!(!buckets_stand_as(&before, &store));
    #[cfg(unix)]
    {
        let set_back = std::fs::FileTimes::new().set_modified(time);
        let folder = std::fs::File::open(&moved).unwrap();
        folder.set_times(set_back).unwrap();
        both(Some(255));
        assert!(!buckets_stand_as(&before, &store));
    }
    std::fs::create_dir(store.join("not-a-bucket")).unwrap();
    both(None);
}

/// An answer for all buckets in one go counts only when it says that nothing
/// moved: exFAT numbers files differently there (FR-005g).
#[test]
fn an_answer_in_one_go_that_differs_is_asked_again_of_each_bucket() {
    use super::super::{buckets_stand_as_asked, settled_buckets, shard_buckets_digest};

    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    for bucket in ["0a", "ff"] {
        std::fs::create_dir(store.join(bucket)).unwrap();
    }
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    let whole = shard_buckets_digest(&settled_buckets(store).unwrap());
    let one_missing = |store: &Path| {
        let mut buckets = settled_buckets(store)?;
        buckets.remove("ff");
        Some(buckets)
    };
    assert!(buckets_stand_as_asked(&whole, store, settled_buckets));
    assert!(buckets_stand_as_asked(&whole, store, |_| None));
    assert!(buckets_stand_as_asked(&whole, store, one_missing));
    assert!(!buckets_stand_as_asked("another", store, one_missing));
}
