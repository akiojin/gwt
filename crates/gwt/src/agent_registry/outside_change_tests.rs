use super::*;
use gwt_core::test_support::ScopedGwtHome;

/// A repository whose identity comes from its remote, so it keeps its key when
/// its folder moves.
fn repository(place: &Path) {
    fs::create_dir_all(place.join(".git")).unwrap();
    fs::write(place.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        place.join(".git/config"),
        "[remote \"origin\"]\n    url = https://github.com/example/moved.git\n",
    )
    .unwrap();
}

fn stop_request(root: &Path) -> crate::scheduler::SchedulerRuntimeStopRequest {
    crate::scheduler::SchedulerRuntimeStopRequest {
        issue_number: 300,
        window_id: "agent-1".into(),
        session_id: "stopped-session".into(),
        execution_identity: gwt_agent::SessionExecutionIdentity {
            session_id: "stopped-session".into(),
            repo_hash: None,
            project_state_root: Some(root.to_path_buf()),
            worktree_path: root.join("work/issue-300"),
            branch: "work/issue-300".into(),
            agent_id: gwt_agent::AgentId::Codex,
            linked_issue_number: Some(300),
            execution_binding: gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: "stopped-session".into(),
                repo_hash: "repo".into(),
                owner_kind: "issue".into(),
                owner_number: 300,
                identity: gwt_agent::ExecutionBindingIdentity {
                    generation_id: "generation".into(),
                    binding_id: "binding".into(),
                    ledger_head_hash: "head".into(),
                },
                capability_generation: 1,
            },
        },
        host_pid: 1,
        host_started_at: 1,
        runtime_incarnation: 1,
        child_pid: 1,
        child_started_at: 1,
        requested_at: "2026-12-12T17:55:37Z".into(),
    }
}

/// A place as gwt's files hold it: JSON doubles the `\` of a Windows path.
fn in_json(place: &Path) -> String {
    let quoted = serde_json::to_string(place).unwrap();
    quoted.trim_matches('"').to_string()
}

struct Fixture {
    _home: ScopedGwtHome,
    dir: tempfile::TempDir,
    key: String,
    path: PathBuf,
}

impl Fixture {
    /// One enrolled project at `old`, with a queue and a place in its record.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = ScopedGwtHome::set(dir.path().join("home"));
        let old = dir.path().join("old").join("project");
        repository(&old);
        ensure_active_for_project(&old).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&old);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            let mut monitor = crate::SchedulerState::with_prefs(Default::default(), prefs.clone());
            monitor.terminal_queue_push(&[300, 100, 200], "operator", "2026-12-12T00:00:00Z");
            *prefs = monitor.prefs();
            prefs.monitor_runtime_stop_requests = vec![stop_request(&old)];
            Ok(())
        })
        .unwrap();
        Self {
            key: source_key(&path).unwrap(),
            _home: home,
            dir,
            path,
        }
    }

    fn place(&self, name: &str) -> PathBuf {
        let named: PathBuf = name.split('/').collect();
        self.dir.path().join(named).join("project")
    }

    /// What a person does by hand: move the folder, and replace its path in
    /// gwt's files. The generation inside `agents.json` keeps the old one.
    fn move_folder(&self) {
        fs::create_dir_all(self.dir.path().join("new/place")).unwrap();
        fs::rename(self.place("old"), self.place("new/place")).unwrap();
        self.rename_in_copy();
    }

    fn rename_in_copy(&self) {
        self.edit_copy(|copy| {
            copy.replace(
                &in_json(&self.place("old")),
                &in_json(&self.place("new/place")),
            )
        });
    }

    fn edit_copy(&self, edit: impl Fn(&str) -> String) {
        for file in [&self.path, &self.path.with_extension("committed.json")] {
            let before = fs::read_to_string(file).unwrap();
            let after = edit(&before);
            assert_ne!(before, after, "the edit changes the copy");
            fs::write(file, after).unwrap();
        }
    }

    fn queue(&self) -> Vec<u64> {
        crate::load_scheduler_prefs(&self.path)
            .unwrap()
            .terminal_queues
            .into_values()
            .flat_map(|queue| queue.entries)
            .map(|entry| entry.number)
            .collect()
    }

    fn kept_beside(&self) -> Vec<String> {
        fs::read_dir(self.path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains("registry-quarantine"))
            .map(|path| fs::read_to_string(path).unwrap())
            .collect()
    }
}

#[test]
fn a_project_whose_folder_was_moved_by_hand_starts_again_and_keeps_its_queue() {
    let fixture = Fixture::new();
    let committed = fs::read_to_string(&fixture.path).unwrap();
    fixture.move_folder();
    let copy = fs::read_to_string(&fixture.path).unwrap();
    assert!(
        crate::load_scheduler_prefs(&fixture.path).is_err(),
        "the fixture reproduces the refused record"
    );
    let row = &status(Some(&fixture.key)).unwrap().projects[0];
    assert!(row.conflict && row.floor_conflict);
    assert_eq!(
        row.recovery_action,
        Some(RegistryReconcileAction::AdoptMovedMirror)
    );

    ensure_active_for_owner(&fixture.place("new/place")).unwrap();

    assert_eq!(fixture.queue(), [300, 100, 200]);
    let prefs = crate::load_scheduler_prefs(&fixture.path).unwrap();
    assert_eq!(
        prefs.monitor_runtime_stop_requests[0]
            .execution_identity
            .project_state_root,
        Some(fixture.place("new/place"))
    );
    assert_eq!(fs::read_to_string(&fixture.path).unwrap(), copy);
    assert_eq!(fixture.kept_beside(), [committed]);
    let row = &status(Some(&fixture.key)).unwrap().projects[0];
    assert!(!row.conflict && !row.floor_conflict && !row.pending);
    crate::try_mutate_scheduler_prefs(&fixture.path, |prefs| {
        prefs.enabled = !prefs.enabled;
        Ok(())
    })
    .expect("the project can be changed again");
    ensure_active_for_owner(&fixture.place("new/place")).unwrap();
    assert_eq!(fixture.kept_beside().len(), 1, "it is followed once");
}

#[test]
fn a_new_project_starts_beside_one_whose_folder_was_moved() {
    let fixture = Fixture::new();
    fixture.move_folder();
    let other = fixture.dir.path().join("other");
    repository(&other);
    fs::write(
        other.join(".git/config"),
        "[remote \"origin\"]\n    url = https://github.com/example/other.git\n",
    )
    .unwrap();
    let path = crate::scheduler_prefs_path_for_repo_path(&other);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let legacy = serde_json::to_vec(&SchedulerPrefs::default()).unwrap();
    fs::write(&path, &legacy).unwrap();
    fs::write(path.with_extension("committed.json"), &legacy).unwrap();
    ensure_active_for_project(&other).unwrap();
    assert_eq!(fixture.queue(), [300, 100, 200]);
}

#[test]
fn a_folder_that_is_not_where_the_copy_says_waits_for_the_person() {
    let fixture = Fixture::new();
    // The copy names a new folder, and the project is still in the old one.
    fixture.rename_in_copy();
    let copy = fs::read_to_string(&fixture.path).unwrap();
    assert!(ensure_active_for_owner(&fixture.place("old")).is_err());
    assert_eq!(fs::read_to_string(&fixture.path).unwrap(), copy);
    assert!(fixture.kept_beside().is_empty(), "nothing was changed");

    let offer = record_repair(&fixture.key).unwrap().unwrap();
    let folders = offer.folders.unwrap();
    assert!(folders.recorded.found && !folders.changed.found);
    assert!(repair_record(&fixture.key, "an-earlier-offer", RecordSide::Changed).is_err());
    let folder = repair_record(&fixture.key, &offer.id, RecordSide::Recorded).unwrap();
    assert_eq!(folder, Some(fixture.place("old")));
    assert_eq!(fixture.queue(), [300, 100, 200]);
    assert_eq!(record_repair(&fixture.key).unwrap(), None);
}

/// Every file and folder under `place`, with what it holds.
fn everything_in(place: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![place.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path.clone());
                found.insert(path, None);
            } else {
                let contents = fs::read(&path).unwrap();
                found.insert(path, Some(contents));
            }
        }
    }
    found
}

#[test]
fn a_repository_in_both_folders_waits_for_the_person_and_neither_is_touched() {
    for side in [RecordSide::Changed, RecordSide::Recorded] {
        let fixture = Fixture::new();
        let (old, new) = (fixture.place("old"), fixture.place("new/place"));
        repository(&new);
        for place in [&old, &new] {
            fs::create_dir_all(place.join("work/issue-300")).unwrap();
            fs::write(place.join("work/issue-300/unsaved"), "not committed").unwrap();
            fs::create_dir_all(place.join(".git/refs/heads/work")).unwrap();
            fs::write(place.join(".git/refs/heads/work/issue-300"), "0123").unwrap();
        }
        fixture.rename_in_copy();
        let before = (everything_in(&old), everything_in(&new));

        assert!(
            ensure_active_for_owner(&new).is_err(),
            "gwt does not choose"
        );
        assert!(
            ensure_active_for_owner(&old).is_err(),
            "gwt does not choose"
        );
        assert!(fixture.kept_beside().is_empty());

        let offer = record_repair(&fixture.key).unwrap().unwrap();
        assert_eq!(
            offer.folders,
            Some(RecordFolders {
                recorded: RecordFolder {
                    path: old.to_str().unwrap().into(),
                    found: true,
                },
                changed: RecordFolder {
                    path: new.to_str().unwrap().into(),
                    found: true,
                },
            })
        );
        let chosen = match side {
            RecordSide::Recorded => &old,
            RecordSide::Changed => &new,
        };
        assert_eq!(
            repair_record(&fixture.key, &offer.id, side)
                .unwrap()
                .as_ref(),
            Some(chosen)
        );
        ensure_active_for_owner(chosen).unwrap();
        assert_eq!(fixture.queue(), [300, 100, 200]);
        let prefs = crate::load_scheduler_prefs(&fixture.path).unwrap();
        assert_eq!(
            prefs.monitor_runtime_stop_requests[0]
                .execution_identity
                .project_state_root
                .as_ref(),
            Some(chosen)
        );
        assert!(!fixture.kept_beside().is_empty(), "the other side is kept");
        assert_eq!(before, (everything_in(&old), everything_in(&new)));
    }
}

#[test]
fn a_copy_that_says_anything_else_is_never_taken_over_unasked() {
    let fixture = Fixture::new();
    let committed = fs::read_to_string(&fixture.path).unwrap();
    fixture.move_folder();
    // Besides the folder, the queue differs too.
    fixture.edit_copy(|copy| copy.replacen("\"number\": 100", "\"number\": 101", 1));
    let copy = fs::read_to_string(&fixture.path).unwrap();
    assert!(ensure_active_for_owner(&fixture.place("new/place")).is_err());
    assert_eq!(fs::read_to_string(&fixture.path).unwrap(), copy);
    let row = &status(Some(&fixture.key)).unwrap().projects[0];
    assert_eq!(
        row.recovery_action,
        Some(RegistryReconcileAction::QuarantineReplayMirror)
    );

    // gwt's own record comes back, and the changed copy stays beside it.
    let offer = record_repair(&fixture.key).unwrap().unwrap();
    assert_eq!(offer.folders, None);
    assert_eq!(
        offer.recorded,
        Some(RecordFolder {
            path: fixture.place("old").display().to_string(),
            found: false,
        }),
        "the person sees that gwt's own record names a place without it"
    );
    assert!(offer.changed_at.is_some());
    assert!(repair_record(&fixture.key, &offer.id, RecordSide::Changed).is_err());
    repair_record(&fixture.key, &offer.id, RecordSide::Recorded).unwrap();
    assert_eq!(fs::read_to_string(&fixture.path).unwrap(), committed);
    assert_eq!(fixture.kept_beside(), [copy.clone(), copy]);
    assert_eq!(fixture.queue(), [300, 100, 200]);
}

#[test]
fn only_one_move_of_whole_folders_explains_a_difference() {
    let record = |places: [&str; 2]| serde_json::json!({"n": 1, "places": places}).to_string();
    let moved = |before, after| move_between(&record(before), &record(after));
    assert_eq!(
        moved(
            [r"E:\gwt", r"PS E:\gwt\work> cd E:\gwt-app"],
            [
                r"E:\Workspace\gwt",
                r"PS E:\Workspace\gwt\work> cd E:\gwt-app"
            ],
        ),
        Some(Move {
            from: r"E:\gwt".into(),
            to: r"E:\Workspace\gwt".into()
        })
    );
    // Two different moves, a changed word, and a changed number.
    assert_eq!(moved(["/a/x", "/a/y"], ["/b/x", "/c/y"]), None);
    assert_eq!(moved(["/a/x", "held"], ["/b/x", "free"]), None);
    assert_eq!(
        move_between(r#"{"n":1,"at":"/a"}"#, r#"{"n":2,"at":"/b"}"#),
        None
    );
}

/// What the records of a Windows computer held after its folders were moved.
#[test]
fn a_move_is_seen_however_a_text_separates_the_folders() {
    let record = |texts: &[&str]| serde_json::json!({ "texts": texts }).to_string();
    let root = (r"E:\gwt", r"E:\Workspace\gwt");
    let explained = |before: &str, after: &str| {
        move_between(&record(&[root.0, before]), &record(&[root.1, after]))
    };
    for (before, after) in [
        ("E:/gwt/work/a", "E:/Workspace/gwt/work/a"),
        (r"E:/gwt/work\a", r"E:/Workspace/gwt/work\a"),
        (r"E:\gwt/work/a", r"E:\Workspace\gwt/work/a"),
        (r"\\?\E:\gwt\work", r"\\?\E:\Workspace\gwt\work"),
        // A quoted text, and one that is quoted again.
        (
            r#"{"cwd":"E:\\gwt\\work"}"#,
            r#"{"cwd":"E:\\Workspace\\gwt\\work"}"#,
        ),
        (r"E:\\\\gwt\\\\work", r"E:\\\\Workspace\\\\gwt\\\\work"),
        // Windows does not tell these apart.
        (r"e:\GWT\work", r"E:\Workspace\gwt\work"),
        // One place among others, a neighbour, and one that was left.
        (
            r"cd E:/gwt && cp E:\gwt\日本 語.txt E:\gwt-app",
            r"cd E:/Workspace/gwt && cp E:\Workspace\gwt\日本 語.txt E:\gwt-app",
        ),
        (r"E:\gwt\a and E:/gwt/b", r"E:\Workspace\gwt\a and E:/gwt/b"),
    ] {
        assert!(explained(before, after).is_some(), "{before}");
        // Anything else that differs there is no move.
        assert_eq!(
            explained(&format!("{before} 1"), &format!("{after} 2")),
            None
        );
        assert_eq!(explained(before, &format!("{after}x")), None);
    }
    for (before, after) in [
        (r"E:\gwt-app", r"E:\Workspace\gwt-app"),
        (r"F:\gwt\a", r"E:\Workspace\gwt\a"),
        (r"E:\gwt\a", r"E:\Workspace\GWT2\a"),
        (r"E:gwt\a", r"E:\Workspace\gwt\a"),
    ] {
        assert_eq!(explained(before, after), None, "{before}");
    }

    // Without a drive the case tells two folders apart, and a new place may
    // start with the old one.
    let moved = |before: &[&str], after: &[&str]| move_between(&record(before), &record(after));
    assert!(moved(&["/a/x", "/A/x"], &["/b/x", "/b/x"]).is_none());
    assert!(moved(&["/a", "/a/b/c and /a"], &["/a/b", "/a/b/c and /a/b"]).is_some());
}

/// The record of a computer that wrote its places in both ways.
#[test]
fn a_record_that_names_its_folder_in_two_ways_follows_it() {
    let fixture = Fixture::new();
    let old = fixture.place("old");
    let screen = format!(
        "PS {0}> type \"{1}\"",
        old.display(),
        old.display().to_string().replace(['/', '\\'], "\\\\")
    );
    crate::try_mutate_scheduler_prefs(&fixture.path, |prefs| {
        prefs.monitor_runtime_stop_requests[0].window_id = screen.clone();
        Ok(())
    })
    .unwrap();
    let doubled = |place: PathBuf| {
        // As JSON holds a `\\` of the text itself.
        place.display().to_string().replace(['/', '\\'], "\\\\\\\\")
    };
    fixture.move_folder();
    fixture.edit_copy(|copy| {
        copy.replace(&doubled(old.clone()), &doubled(fixture.place("new/place")))
    });
    let row = &status(Some(&fixture.key)).unwrap().projects[0];
    assert_eq!(
        row.recovery_action,
        Some(RegistryReconcileAction::AdoptMovedMirror)
    );
    ensure_active_for_owner(&fixture.place("new/place")).unwrap();
    assert_eq!(fixture.queue(), [300, 100, 200]);
}

#[test]
fn the_window_and_the_daemons_may_follow_a_moved_project_at_once() {
    let fixture = Fixture::new();
    fixture.move_folder();
    let place = fixture.place("new/place");
    let home = fixture.dir.path().join("home");
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let _home = ScopedGwtHome::set(&home);
                start.wait();
                ensure_active_for_owner(&place).unwrap();
            });
        }
    });
    assert_eq!(fixture.kept_beside().len(), 1, "it is put right once");
    assert_eq!(fixture.queue(), [300, 100, 200]);
}
