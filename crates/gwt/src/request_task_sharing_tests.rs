use super::*;
use gwt_core::{
    pm_request_tasks::{HistoricalSource, HistoricalStatus},
    test_support::{fixture_git_command, ScopedGwtHome},
};

const ORIGINAL: &str = "the words that were said";

/// Two machines with their own home and the same project.
pub(super) struct Fixture {
    pub(super) directory: tempfile::TempDir,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let git = |path: &Path, args: &[&str]| {
            std::fs::create_dir_all(path).unwrap();
            assert!(fixture_git_command(path)
                .args(args)
                .status()
                .unwrap()
                .success());
        };
        git(
            &directory.path().join("remote.git"),
            &["init", "--bare", "--quiet", "."],
        );
        let project = directory.path().join("project");
        git(&project, &["init", "--quiet", "."]);
        git(
            &project,
            &["remote", "add", "origin", "https://example.com/me/app.git"],
        );
        for machine in ["desk", "laptop"] {
            std::fs::create_dir_all(directory.path().join(machine)).unwrap();
        }
        Self { directory }
    }

    pub(super) fn project(&self) -> PathBuf {
        self.directory.path().join("project")
    }

    pub(super) fn remote(&self) -> String {
        let remote = self.directory.path().join("remote.git");
        remote.to_string_lossy().into_owned()
    }

    pub(super) fn on<T>(&self, machine: &str, work: impl FnOnce(&Path) -> T) -> T {
        let home = self.directory.path().join(machine);
        let _home = ScopedGwtHome::set(&home);
        std::fs::create_dir_all(home.join(".gwt")).unwrap();
        std::fs::write(
            gwt_core::paths::gwt_config_path(),
            toml::to_string(&toml::Table::from_iter([(
                "task_sharing".to_string(),
                toml::Value::Table(toml::Table::from_iter([(
                    "remote".to_string(),
                    toml::Value::String(self.remote()),
                )])),
            )]))
            .unwrap(),
        )
        .unwrap();
        work(&self.project())
    }

    pub(super) fn sync(&self, machine: &str) -> View {
        self.on(machine, |project| sync_now(project).unwrap())
    }

    pub(super) fn track(&self, machine: &str, id: &str) {
        self.on(machine, |project| {
            let store = TaskStore::for_repo(project);
            let request = Request {
                operation_id: format!("import-{id}"),
                expected_revision: store.read().unwrap().map_or(0, |state| state.revision),
                reason: "asked".into(),
                action: Action::ImportHistory {
                    source: HistoricalSource {
                        id: format!("source-{id}"),
                        project_key: project_key(project),
                        original: Some(ORIGINAL.into()),
                        status: HistoricalStatus::Incomplete,
                        completion_evidence: vec![],
                    },
                    root: draft(id),
                },
            };
            store.apply(&pm(), &request).unwrap();
        });
    }

    fn status(&self, machine: &str, id: &str) -> TaskStatus {
        self.on(machine, |project| {
            let state = TaskStore::for_repo(project).read().unwrap().unwrap();
            state.tasks[id].status
        })
    }
}

fn pm() -> pm_request_tasks::Actor {
    pm_request_tasks::Actor {
        kind: ActorKind::Pm,
        id: "pm".into(),
    }
}

fn draft(id: &str) -> TaskDraft {
    TaskDraft {
        id: id.into(),
        title: format!("title of {id}"),
        purpose: "purpose".into(),
        completion_conditions: vec!["it works".into()],
        issue_numbers: vec![7],
        goal_ids: vec![],
        assignee: None,
    }
}

fn progress(id: &str, next: &str) -> Action {
    Action::Progress {
        task_id: id.into(),
        status: TaskStatus::InProgress,
        wait_reason: None,
        next_action: next.into(),
    }
}

fn only_task(view: &View) -> &TaskView {
    assert_eq!(view.machines.len(), 1, "{view:?}");
    assert_eq!(view.machines[0].tasks.len(), 1, "{view:?}");
    &view.machines[0].tasks[0]
}

#[test]
fn a_change_from_another_machine_reaches_the_holder_and_comes_back_once() {
    let fixture = Fixture::new();
    fixture.track("desk", "report");
    fixture.sync("desk");
    let seen = fixture.sync("laptop");
    let task = only_task(&seen).clone();
    assert_eq!(task.task.draft, draft("report"));
    assert!(!task.change_waiting);

    let change = |action: &Action| {
        fixture.on("laptop", |project| {
            request_change(project, &task.item, task.seen, action)
        })
    };
    for refused in [
        progress("another", "x"),
        Action::ClassifyNonTask {
            source_id: "source-report".into(),
        },
    ] {
        assert!(matches!(change(&refused), Err(SharingError::Invalid(_))));
    }
    change(&progress("report", "write it")).unwrap();
    assert!(matches!(
        change(&Action::Cancel {
            task_id: "report".into()
        }),
        Err(SharingError::Invalid(_))
    ));
    // The holder is away: the change is shown as waiting, not as done.
    let waiting = fixture.sync("laptop");
    assert!(only_task(&waiting).change_waiting);
    assert_eq!(only_task(&waiting).task.status, TaskStatus::Pending);

    for _ in 0..3 {
        fixture.sync("desk");
    }
    assert_eq!(fixture.status("desk", "report"), TaskStatus::InProgress);
    let done = fixture.sync("laptop");
    assert_eq!(only_task(&done).task.status, TaskStatus::InProgress);
    assert!(done.waiting.is_empty());
    assert_eq!(
        done.settled[0].outcome,
        ChangeOutcome::Applied {
            version: only_task(&done).seen
        }
    );
    // With nothing new, nothing is sent again.
    let before = fixture.on("laptop", |project| {
        load(project, &fixture.remote()).unwrap().published
    });
    fixture.sync("laptop");
    fixture.on("laptop", |project| {
        let state = load(project, &fixture.remote()).unwrap();
        assert_eq!(state.published, before);
        assert!(state.delivered);
    });
    // The answered request is dropped on both sides, and took effect once.
    fixture.sync("laptop");
    fixture.sync("desk");
    fixture.on("desk", |project| {
        assert!(load(project, &fixture.remote()).unwrap().results.is_empty());
        let state = TaskStore::for_repo(project).read().unwrap().unwrap();
        assert_eq!(state.revision, 2);
        assert_eq!(state.receipts[1].actor.kind, ActorKind::User);
    });
}

#[test]
fn a_change_to_something_that_moved_on_is_refused() {
    let fixture = Fixture::new();
    fixture.track("desk", "report");
    fixture.sync("desk");
    let task = only_task(&fixture.sync("laptop")).clone();
    fixture.on("laptop", |project| {
        let cancel = Action::Cancel {
            task_id: "report".into(),
        };
        request_change(project, &task.item, task.seen, &cancel).unwrap();
    });
    fixture.sync("laptop");
    fixture.on("desk", |project| {
        let request = Request {
            operation_id: "local".into(),
            expected_revision: 1,
            reason: "started".into(),
            action: progress("report", "already on it"),
        };
        TaskStore::for_repo(project).apply(&pm(), &request).unwrap();
    });
    fixture.sync("desk");
    assert_eq!(fixture.status("desk", "report"), TaskStatus::InProgress);
    let view = fixture.sync("laptop");
    assert!(matches!(
        view.settled[0].outcome,
        ChangeOutcome::Refused { .. }
    ));
    assert_eq!(only_task(&view).task.status, TaskStatus::InProgress);
}

#[test]
fn a_result_that_was_not_saved_is_found_again_instead_of_repeated() {
    let fixture = Fixture::new();
    fixture.track("desk", "report");
    fixture.sync("desk");
    let task = only_task(&fixture.sync("laptop")).clone();
    let request = fixture.on("laptop", |project| {
        request_change(project, &task.item, task.seen, &progress("report", "go")).unwrap()
    });
    fixture.on("desk", |project| {
        let store = TaskStore::for_repo(project);
        let from = &request.actor.machine;
        let first = apply(&store, &request.to, from, &request).unwrap();
        assert!(matches!(first, ChangeOutcome::Applied { .. }));
        assert_eq!(apply(&store, &request.to, from, &request).unwrap(), first);
        assert_eq!(store.read().unwrap().unwrap().revision, 2);
        // Another machine cannot reuse the id, and nobody can reach past the item.
        let other = MachineId::generate();
        assert!(matches!(
            apply(&store, &request.to, &other, &request).unwrap(),
            ChangeOutcome::Refused { .. }
        ));
        assert!(matches!(
            apply(&store, &other, from, &request).unwrap(),
            ChangeOutcome::Refused { .. }
        ));
    });
}

#[test]
fn what_was_said_never_leaves_the_machine() {
    let fixture = Fixture::new();
    fixture.track("desk", "report");
    fixture.sync("desk");
    let remote = PathBuf::from(fixture.remote());
    let git = |args: &[&str]| {
        let output = fixture_git_command(&remote).args(args).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let objects = git(&["cat-file", "--batch-all-objects", "--batch"]);
    assert!(objects.contains("title of report"));
    for private in [ORIGINAL, "source-report", "asked"] {
        assert!(!objects.contains(private), "{private}");
    }
}

#[test]
fn nothing_happens_without_a_remote() {
    let fixture = Fixture::new();
    let home = fixture.directory.path().join("off");
    std::fs::create_dir_all(&home).unwrap();
    let _home = ScopedGwtHome::set(&home);
    let project = fixture.project();
    maybe_spawn(
        &project,
        &gwt_config::TaskSharingConfig::default(),
        &crate::SchedulerState::new(crate::SchedulerConfig::default()),
    );
    assert_eq!(view(&project).unwrap(), View::default());
    assert!(matches!(sync_now(&project), Err(SharingError::Off)));
    assert!(!root().exists());
    assert!(!project_dir(&project).join(STATE_FILE).exists());
}

#[test]
fn a_github_repository_is_used_only_while_it_is_known_to_be_private() {
    let at = |seconds| UtcTimestamp::from_unix_seconds(seconds).unwrap();
    let mut state = State {
        remote: "git@github.com:Me/Shared.git".into(),
        ..State::default()
    };
    let refused = |result| matches!(result, Err(SharingError::NotPrivate(_)));
    let offline = |_: &str| Err("offline".to_string());
    assert!(refused(confirm_private(&mut state, at(0), offline)));
    assert!(refused(confirm_private(&mut state, at(0), |_| Ok(false))));
    confirm_private(&mut state, at(0), |repository| {
        assert_eq!(repository, "me/shared");
        Ok(true)
    })
    .unwrap();
    let asked = |_: &str| panic!("asked again too early");
    confirm_private(&mut state, at(PRIVATE_CHECK_SECONDS - 1), asked).unwrap();
    // A short outage does not stop the machines; a public repository does.
    confirm_private(&mut state, at(PRIVATE_CHECK_SECONDS), offline).unwrap();
    assert!(refused(confirm_private(
        &mut state,
        at(PRIVATE_GRACE_SECONDS),
        offline
    )));
    assert!(refused(confirm_private(
        &mut state,
        at(PRIVATE_CHECK_SECONDS),
        |_| Ok(false)
    )));
    assert!(refused(confirm_private(
        &mut state,
        at(PRIVATE_CHECK_SECONDS + 1),
        offline
    )));

    state.remote = "/srv/shared.git".into();
    confirm_private(&mut state, at(0), |_| panic!("not on GitHub")).unwrap();
}

#[test]
fn finished_requests_are_shared_only_as_far_back_as_the_limit() {
    let fixture = Fixture::new();
    for index in 0..MAX_FINISHED + 2 {
        let id = format!("t{index:03}");
        fixture.track("desk", &id);
        if index != 0 {
            fixture.on("desk", |project| {
                let store = TaskStore::for_repo(project);
                let request = Request {
                    operation_id: format!("cancel-{id}"),
                    expected_revision: store.read().unwrap().unwrap().revision,
                    reason: "dropped".into(),
                    action: Action::Cancel { task_id: id },
                };
                store.apply(&pm(), &request).unwrap();
            });
        }
    }
    fixture.on("desk", |project| {
        let state = TaskStore::for_repo(project).read().unwrap().unwrap();
        let records = records(&state, &MachineId::generate()).unwrap();
        let shared: Vec<&str> = records
            .iter()
            .map(|record| record.item.rsplit(':').next().unwrap())
            .collect();
        assert_eq!(shared.len(), MAX_FINISHED + 1);
        // The open one stays, however old; the oldest finished one goes.
        assert_eq!(shared[..2], ["t000", "t002"]);
    });
}

/// FR-011: the holder keeps its texts in full whatever comes back.
#[test]
fn a_change_from_another_machine_keeps_what_only_the_holder_has() {
    let fixture = Fixture::new();
    let conditions = ["tell a@example.com", "tell b@example.com", "it works"];
    let whole = TaskDraft {
        title: "Set API_KEY=abc123".into(),
        completion_conditions: conditions.map(String::from).to_vec(),
        ..draft("report")
    };
    fixture.track("desk", "report");
    let on_desk = |action: Action, id: &str| {
        fixture.on("desk", |project| {
            let store = TaskStore::for_repo(project);
            let request = Request {
                operation_id: id.into(),
                expected_revision: store.read().unwrap().unwrap().revision,
                reason: "asked".into(),
                action,
            };
            store.apply(&pm(), &request).unwrap();
        })
    };
    let update = |task: TaskDraft| Action::Update { task };
    on_desk(update(whole.clone()), "whole");
    let held = || {
        fixture.on("desk", |project| {
            let state = TaskStore::for_repo(project).read().unwrap().unwrap();
            state.tasks["report"].clone()
        })
    };
    // One change of the laptop, and what the desk made of it.
    let ask = |change: &dyn Fn(&SharedTask) -> Action| {
        fixture.sync("desk");
        let task = only_task(&fixture.sync("laptop")).clone();
        let text = serde_json::to_string(&task.task).unwrap();
        for private in ["abc123", "@example.com"] {
            assert!(!text.contains(private), "{text}");
        }
        fixture.on("laptop", |project| {
            let asked = request_change(project, &task.item, task.seen, &change(&task.task));
            let sent = asked.unwrap().change.to_string();
            assert!(!sent.contains("d@example.com"), "{sent}");
        });
        fixture.sync("laptop");
        fixture.sync("desk");
        let done = fixture.sync("laptop");
        fixture.sync("desk");
        done.settled.last().unwrap().outcome.clone()
    };
    let applied = |outcome| matches!(outcome, ChangeOutcome::Applied { .. });

    let goal = "tell d@example.com";
    assert!(applied(ask(&|seen| update(TaskDraft {
        purpose: goal.into(),
        ..seen.draft.clone()
    }))));
    let now = held();
    assert_eq!(now.draft.title, whole.title);
    assert_eq!(now.draft.completion_conditions, conditions);
    assert_eq!(now.draft.purpose, "tell [REDACTED MAIL]");

    on_desk(progress("report", "ask c@example.com"), "next");
    assert!(applied(ask(&|seen| {
        progress("report", seen.next_action.as_deref().unwrap())
    })));
    assert_eq!(held().next_action.unwrap(), "ask c@example.com");

    // Nobody can say what stood in the part that did not leave the desk.
    assert!(!applied(ask(&|seen| update(TaskDraft {
        title: format!("{} now", seen.draft.title),
        ..seen.draft.clone()
    }))));
    assert_eq!(held().draft.title, whole.title);
    assert!(applied(ask(&|seen| update(TaskDraft {
        title: "Set the key".into(),
        ..seen.draft.clone()
    }))));
    assert_eq!(held().draft.title, "Set the key");
}

/// The PM shares from its own worktree, the scan of Issues from the project's
/// folder. Both must hide the same, or the holder does not know its text again.
#[test]
fn the_holder_knows_its_texts_wherever_they_were_shared_from() {
    let fixture = Fixture::new();
    fixture.track("desk", "report");
    let from_pm = || {
        fixture.on("desk", |project| {
            let worktree = project_dir(project).join("pm/worktree");
            std::fs::create_dir_all(&worktree).unwrap();
            assert_eq!(project_dir(&worktree), project_dir(project));
            sync_now(&worktree).unwrap();
        })
    };
    let from_project = || drop(fixture.sync("desk"));
    let whole = format!(
        "Fix {}/src/a.rs in /home/me/app",
        fixture.project().display()
    );
    // Nothing in it is marked, so nothing would refuse a change around it.
    let place = format!("{}/src/b.rs works", fixture.project().display());
    fixture.on("desk", |project| {
        let request = Request {
            operation_id: "whole".into(),
            expected_revision: 1,
            reason: "asked".into(),
            action: Action::Update {
                task: TaskDraft {
                    title: whole.clone(),
                    completion_conditions: vec![place.clone()],
                    ..draft("report")
                },
            },
        };
        TaskStore::for_repo(project).apply(&pm(), &request).unwrap();
    });
    let (pm_side, project_side): (&dyn Fn(), &dyn Fn()) = (&from_pm, &from_project);
    let sides = [(pm_side, project_side), (project_side, pm_side)];
    for (round, (share, take_in)) in sides.into_iter().enumerate() {
        share();
        let task = only_task(&fixture.sync("laptop")).clone();
        let update = Action::Update {
            task: TaskDraft {
                purpose: format!("purpose {round}"),
                ..task.task.draft.clone()
            },
        };
        fixture
            .on("laptop", |project| {
                request_change(project, &task.item, task.seen, &update)
            })
            .unwrap();
        fixture.sync("laptop");
        take_in();
        fixture.sync("laptop");
        let held = fixture.on("desk", |project| {
            let state = TaskStore::for_repo(project).read().unwrap().unwrap();
            state.tasks["report"].draft.clone()
        });
        assert_eq!(held.purpose, format!("purpose {round}"));
        assert_eq!(held.title, whole);
        assert_eq!(held.completion_conditions, [place.as_str()]);
    }
}

/// Two conditions that look the same from outside: which one went is not known.
#[test]
fn a_removed_condition_that_looks_like_another_is_not_guessed() {
    let task = |conditions: &[&str]| TaskDraft {
        completion_conditions: conditions.iter().map(|text| text.to_string()).collect(),
        ..draft("report")
    };
    let own = task(&["tell a@example.com", "tell b@example.com", "it works"]);
    let back = |conditions: &[&str]| {
        let mut action = Action::Update {
            task: task(conditions),
        };
        keep_own_texts(&mut action, &held(&own)).map(|()| match action {
            Action::Update { task } => task.completion_conditions,
            _ => unreachable!(),
        })
    };
    let mail = "tell [REDACTED MAIL]";
    assert!(back(&[mail, "it works"]).is_err());
    assert_eq!(back(&["it works"]).unwrap(), ["it works"]);
    assert_eq!(back(&[mail, mail]).unwrap(), own.completion_conditions[..2]);
}

fn held(draft: &TaskDraft) -> Task {
    let fixture = Fixture::new();
    fixture.track("desk", &draft.id);
    let task = fixture.on("desk", |project| {
        let state = TaskStore::for_repo(project).read().unwrap().unwrap();
        state.tasks[&draft.id].clone()
    });
    Task {
        draft: draft.clone(),
        ..task
    }
}

/// A claim on a public Issue shows a marker. The other computers of the same
/// person still go by their name on the screen, and only there.
#[test]
fn another_own_computer_has_its_name_on_the_screen() {
    let fixture = Fixture::new();
    let claim = |machine| {
        fixture.on(machine, |_| {
            let host = crate::process::current_hostname();
            gwt_core::public_identity::owner(&marker(&this_machine().unwrap(), &host), 7)
        })
    };
    let laptop = claim("laptop");
    let seen = |machine| fixture.on(machine, |_| crate::process::claim_computer_name(&laptop));
    assert!(seen("desk").starts_with("Computer "));

    fixture.track("laptop", "report");
    fixture.sync("laptop");
    fixture.sync("desk");
    assert_eq!(seen("desk"), crate::process::current_hostname());
    assert!(!laptop.contains(&crate::process::current_hostname()));
}

#[test]
fn a_damaged_computer_name_store_is_reported_and_left_intact() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let path = names_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let damaged = b"not a names map";
    std::fs::write(&path, damaged).unwrap();
    assert!(note_names(&[computer_document("fixture-new")]).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
}

fn computer_document(name: &str) -> Document {
    Document::new(
        Purpose::OwnMachines,
        "fixture-project",
        "fixture-machine".to_string().try_into().unwrap(),
        name,
        UtcTimestamp::from_unix_seconds(1).unwrap(),
    )
}

#[test]
fn a_full_computer_name_store_keeps_the_existing_bytes() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let path = names_path();
    let documents: Vec<_> = (0..MAX_COMPUTER_NAMES)
        .map(|index| computer_document(&format!("fixture-{index}")))
        .collect();
    note_names(&documents).unwrap();
    let saved = std::fs::read(&path).unwrap();

    assert!(note_names(&[computer_document("another-fixture")]).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    assert_eq!(own_computer_names().unwrap().len(), MAX_COMPUTER_NAMES);
}

#[test]
fn computers_discovered_by_two_projects_are_both_remembered() {
    let home = tempfile::tempdir().unwrap();
    let started = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for name in ["fixture-desk", "fixture-laptop"] {
            let home = home.path();
            let started = &started;
            scope.spawn(move || {
                let _home = ScopedGwtHome::set(home);
                let mut document = computer_document(name);
                document.project = name.into();
                started.wait();
                note_names(&[document]).unwrap();
            });
        }
    });
    let _home = ScopedGwtHome::set(home.path());
    let mut names = own_computer_names().unwrap();
    names.sort();
    assert_eq!(names, ["fixture-desk", "fixture-laptop"]);
}

#[test]
fn public_text_does_not_publish_peer_names_when_the_name_store_is_unreadable() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let name = "test-fixture-private-workstation";
    note_names(&[computer_document(name)]).unwrap();
    let text = format!("Reproduced on {name}.");
    assert!(!crate::process::public_text(&text).unwrap().contains(name));
    std::fs::write(names_path(), b"unreadable fixture names").unwrap();
    assert!(crate::process::public_text(&text).is_err());
}
