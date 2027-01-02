use super::*;

fn completed_pm_request_task_fixture(repo: &Path) -> gwt_core::pm_request_tasks::TaskStore {
    pm_request_task_fixture(repo, false)
}

fn pm_request_task_fixture(
    repo: &Path,
    capture_only: bool,
) -> gwt_core::pm_request_tasks::TaskStore {
    use gwt_core::pm_request_tasks::{
        Action, Actor, ActorKind, IntakeSource, Request, TaskDraft, TaskStore,
    };

    let store = TaskStore::for_repo(repo);
    let project = gwt_core::pm_peer::project_dir(repo);
    let original = "Synthetic browser-adapter fixture request";
    let source = IntakeSource {
        id: "synthetic-source".into(),
        project_key: project.file_name().unwrap().to_str().unwrap().into(),
        original: original.into(),
        authority: gwt_core::user_instruction::InstructionAuthority {
            session_id: "synthetic-intake-fixture".into(),
            turn_id: "synthetic-human-turn".into(),
            prompt_sha256: gwt_core::pm_authorization::digest(original.as_bytes()),
        },
    };
    for (revision, operation_id, kind, action) in [
        (
            0,
            "fixture-capture",
            ActorKind::Intake,
            Action::Capture { source },
        ),
        (
            1,
            "fixture-decompose",
            ActorKind::Pm,
            Action::Decompose {
                source_id: "synthetic-source".into(),
                root: TaskDraft {
                    id: "synthetic-task".into(),
                    title: "Fixture task".into(),
                    purpose: "Exercise only the browser adapter".into(),
                    completion_conditions: vec!["Synthetic fixture outcome".into()],
                    issue_numbers: vec![],
                    goal_ids: vec![],
                    assignee: None,
                },
                children: vec![],
            },
        ),
        (
            2,
            "fixture-complete",
            ActorKind::Pm,
            Action::Complete {
                task_id: "synthetic-task".into(),
                condition_revision: 1,
                review_generation: 1,
                evidence: vec!["synthetic:fixture-outcome".into()],
            },
        ),
    ] {
        store
            .apply(
                &Actor {
                    kind,
                    id: "synthetic-fixture-actor".into(),
                },
                &Request {
                    operation_id: operation_id.into(),
                    expected_revision: revision,
                    reason: "Seed the browser adapter fixture".into(),
                    action,
                },
            )
            .expect("seed request task");
        if capture_only {
            break;
        }
    }
    store
}

fn pm_request_task_browser_reply(
    runtime: &mut AppRuntime,
    context: &super::super::ProjectContext,
    tasks: &BlockingTestTaskQueue,
    recorded: &Arc<Mutex<Vec<UserEvent>>>,
    client: &str,
    wire: serde_json::Value,
) -> serde_json::Value {
    let request_id = wire["request_id"].clone();
    let id = wire["id"].clone();
    let event = serde_json::from_value(wire).expect("browser request task wire request");
    let mut replies = runtime.handle_frontend_event_for_project(context, client.into(), event);
    drain_queued_blocking_tasks(tasks);
    for completion in std::mem::take(&mut *recorded.lock().unwrap()) {
        if matches!(
            recorded_project_payload(&completion),
            UserEvent::Dispatch(_)
        ) {
            let Some(UserEvent::Dispatch(events)) = runtime.accept_project_completion(completion)
            else {
                panic!("current project must accept its request task completion");
            };
            replies.extend(events);
        }
    }
    assert_eq!(replies.len(), 1, "one correlated request task reply");
    assert!(matches!(&replies[0].target, DispatchTarget::Client(target) if target == client));
    let reply = serde_json::to_value(&replies[0].event).expect("request task reply");
    assert_eq!(reply["kind"], "pm_request_task");
    assert_eq!(reply["id"], id);
    assert_eq!(reply["request_id"], request_id);
    reply["result"].clone()
}

#[test]
fn pm_request_task_browser_detail_uses_opaque_key_and_preserves_legacy_reads() {
    use sha2::{Digest, Sha256};

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = completed_pm_request_task_fixture(&repo);
    let state_path =
        gwt_core::pm_peer::project_dir(&repo).join("project-state/request-tasks/state.json");
    let before = fs::read(&state_path).unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let invoke = |runtime: &mut AppRuntime, wire| {
        pm_request_task_browser_reply(runtime, &context, &tasks, &recorded, "browser-a", wire)
    };
    let key = format!("{:x}", Sha256::digest(b"synthetic-task"));
    let read = serde_json::json!({"kind":"load_pm_request_task", "id":"tab-1::agent-1",
        "request_id":1, "task_key":key, "task_id":""});
    let detail = invoke(&mut runtime, read.clone());
    assert_eq!(detail["state"], "detail");
    assert_eq!(detail["revision"], 3);
    assert_eq!(detail["key"], key);
    let mut key_only = read.clone();
    key_only.as_object_mut().unwrap().remove("task_id");
    assert_eq!(invoke(&mut runtime, key_only), detail);
    assert_eq!(
        detail["detail"]["original"],
        serde_json::json!({
            "text":"Synthetic browser-adapter fixture request", "total_chars":41
        })
    );
    assert_eq!(
        detail["detail"]["evidence"][0]["text"],
        "synthetic:fixture-outcome"
    );
    assert_eq!(detail["detail"]["history_total"], 2);
    assert_eq!(detail["detail"]["history"][0]["revision"], 3);
    assert_eq!(detail["detail"]["history"][1]["revision"], 2);
    let serialized = detail.to_string();
    for excluded in [
        "authority",
        "request_digest",
        "fixture-capture",
        "fixture-complete",
        "synthetic-intake-fixture",
        "synthetic-source",
        "synthetic-task",
    ] {
        assert!(
            !serialized.contains(excluded),
            "private metadata: {excluded}"
        );
    }
    for selector in ["task_id", "receipt_operation_id"] {
        let mut mixed = read.clone();
        mixed[selector] = serde_json::json!("synthetic-task");
        assert_eq!(invoke(&mut runtime, mixed)["code"], "invalid_request");
    }
    let mut unknown = read.clone();
    unknown["task_key"] = serde_json::json!("0".repeat(64));
    assert_eq!(invoke(&mut runtime, unknown)["code"], "missing_task");
    let legacy = invoke(
        &mut runtime,
        serde_json::json!({"kind":"load_pm_request_task",
        "id":"tab-1::agent-1", "request_id":2, "task_id":"synthetic-task"}),
    );
    assert_eq!(legacy["state"], "ready");
    assert_eq!(
        legacy["task"],
        serde_json::to_value(&store.read().unwrap().unwrap().tasks["synthetic-task"]).unwrap()
    );
    assert!(legacy["receipt"].is_null());
    assert_eq!(fs::read(&state_path).unwrap(), before);

    fs::write(
        &state_path,
        br#"{"schema_version":"PRIVATE-DECODE-SENTINEL"}"#,
    )
    .unwrap();
    let error = invoke(&mut runtime, read);
    assert_eq!(error["code"], "unreadable_store");
    assert!(!error.to_string().contains("PRIVATE-DECODE-SENTINEL"));
}

/// Issue #9173 AC-5: what was cancelled comes back unfinished, and the PM has to
/// look at it again.
#[test]
fn a_cancelled_pm_request_task_reopens_unfinished_and_waits_for_the_pm() {
    use gwt_core::pm_request_tasks::{Action, Actor, ActorKind, Request, TaskStatus};

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = completed_pm_request_task_fixture(&repo);
    let apply = |revision, kind, action| {
        let request = Request {
            operation_id: format!("fixture-{revision}"),
            expected_revision: revision,
            reason: "Seed a cancelled task".into(),
            action,
        };
        let id = "synthetic-fixture-actor".into();
        store.apply(&Actor { kind, id }, &request)
    };
    let task_id = || "synthetic-task".to_string();
    apply(3, ActorKind::Pm, Action::Cancel { task_id: task_id() }).unwrap();
    let cancelled = store.read().unwrap().unwrap();
    assert_eq!(
        cancelled.tasks["synthetic-task"].status,
        TaskStatus::Cancelled
    );

    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let applied = pm_request_task_browser_reply(
        &mut runtime,
        &context,
        &tasks,
        &recorded,
        "browser-a",
        serde_json::json!({"kind":"reopen_pm_request_task", "id":"tab-1::agent-1", "request_id":1,
            "request":{"operation_id":"user-reopen", "expected_revision":cancelled.revision,
                "reason":"It is needed after all", "task_id":"synthetic-task"}}),
    );
    assert_eq!(applied["state"], "ready", "{applied}");
    assert_eq!(applied["task"]["status"], "pending");
    assert_eq!(applied["task"]["review_required"], true);
    assert_eq!(applied["receipt"]["actor"]["kind"], "user");

    // Finishing it takes a new look by the PM first.
    let task = store.read().unwrap().unwrap().tasks["synthetic-task"].clone();
    assert!(task.completion.is_none());
    let finish = Action::Complete {
        task_id: task_id(),
        condition_revision: task.condition_revision,
        review_generation: task.review_generation,
        evidence: vec!["synthetic:after-reopen".into()],
    };
    assert!(apply(cancelled.revision + 1, ActorKind::Pm, finish).is_err());
}

#[test]
fn pm_request_task_browser_reopen_resolves_user_and_reconciles_receipts() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = completed_pm_request_task_fixture(&repo);
    let state_path =
        gwt_core::pm_peer::project_dir(&repo).join("project-state/request-tasks/state.json");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    assert!(
        runtime
            .project_state(&context)
            .unwrap()
            .pm_sessions
            .is_empty(),
        "stored tasks remain available without a running PM"
    );
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let invoke = |runtime: &mut AppRuntime, client: &str, wire| {
        pm_request_task_browser_reply(runtime, &context, &tasks, &recorded, client, wire)
    };
    let read = serde_json::json!({"kind":"load_pm_request_task", "id":"tab-1::agent-1", "request_id":1, "task_id":"synthetic-task"});
    let selected = invoke(&mut runtime, "browser-a", read.clone());
    assert_eq!(selected["state"], "ready");
    assert_eq!(selected["revision"], 3);
    assert_eq!(selected["task"]["status"], "completed");
    assert!(selected["receipt"].is_null());

    let mut reopen = serde_json::json!({"kind":"reopen_pm_request_task", "id":"tab-1::agent-1", "request_id":2,
        "request":{"operation_id":"user-reopen", "expected_revision":2, "reason":"The original outcome is still missing", "task_id":"synthetic-task"}});
    let before = fs::read(&state_path).unwrap();
    let stale = invoke(&mut runtime, "browser-a", reopen.clone());
    assert_eq!(stale["state"], "error");
    assert_eq!(stale["code"], "conflict");
    assert_eq!(stale["current_revision"], 3);
    assert_eq!(stale["recovery_operation"], "load_pm_request_task");
    assert_eq!(fs::read(&state_path).unwrap(), before);

    reopen["request"]["expected_revision"] = serde_json::json!(3);
    let applied = invoke(&mut runtime, "browser-a", reopen.clone());
    assert_eq!(applied["state"], "ready");
    assert_eq!(applied["revision"], 4);
    assert_eq!(applied["task"]["status"], "pending");
    assert_eq!(applied["task"]["review_required"], true);
    assert_eq!(
        applied["receipt"]["actor"],
        serde_json::json!({"kind":"user","id":"browser:browser-a"})
    );
    assert_eq!(applied["receipt"]["reason"], reopen["request"]["reason"]);
    let committed = fs::read(&state_path).unwrap();
    assert_eq!(invoke(&mut runtime, "browser-a", reopen.clone()), applied);
    assert_eq!(fs::read(&state_path).unwrap(), committed);

    let foreign_actor = invoke(&mut runtime, "browser-b", reopen);
    assert_eq!(foreign_actor["state"], "error");
    assert_eq!(foreign_actor["code"], "operation_conflict");
    assert_eq!(fs::read(&state_path).unwrap(), committed);
    let mut receipt_read = read;
    receipt_read["request_id"] = serde_json::json!(3);
    receipt_read["receipt_operation_id"] = serde_json::json!("user-reopen");
    let recovered = invoke(&mut runtime, "browser-b", receipt_read);
    assert_eq!(
        recovered, applied,
        "a new browser reads the original actor's receipt without replaying as that actor"
    );
    assert_eq!(store.read().unwrap().unwrap().revision, 4);

    let mut complete = serde_json::json!({"kind":"complete_pm_request_task", "id":"tab-1::agent-1", "request_id":5,
        "request":{"operation_id":"user-complete", "expected_revision":4,
            "reason":"Verified the original outcome", "task_id":"synthetic-task",
            "condition_revision":1,"review_generation":1,"evidence":["synthetic:verified-outcome"]}});
    assert_eq!(
        invoke(&mut runtime, "browser-a", complete.clone())["code"],
        "stale_review"
    );
    complete["request"]["review_generation"] = serde_json::json!(2);
    assert_eq!(
        invoke(&mut runtime, "browser-a", complete.clone())["code"],
        "reassessment_required"
    );
    assert_eq!(fs::read(&state_path).unwrap(), committed);

    store
        .apply(
            &gwt_core::pm_request_tasks::Actor {
                kind: gwt_core::pm_request_tasks::ActorKind::Pm,
                id: "synthetic-reassessment-fixture".into(),
            },
            &gwt_core::pm_request_tasks::Request {
                operation_id: "fixture-fresh-reassessment".into(),
                expected_revision: 4,
                reason: "Fresh assessment after the browser reopened the task".into(),
                action: gwt_core::pm_request_tasks::Action::Reassess {
                    task_id: "synthetic-task".into(),
                    condition_revision: 1,
                    review_generation: 2,
                    next_action: "Verify the remaining original outcome".into(),
                },
            },
        )
        .unwrap();
    let current = invoke(
        &mut runtime,
        "browser-b",
        serde_json::json!({"kind":"load_pm_request_task", "id":"tab-1::agent-1", "request_id":4,
            "task_id":"synthetic-task", "receipt_operation_id":"user-reopen"}),
    );
    assert_eq!(current["revision"], 5);
    assert_eq!(current["task"]["review_required"], false);
    assert_eq!(
        current["task"]["next_action"],
        "Verify the remaining original outcome"
    );
    assert_eq!(current["receipt"], applied["receipt"]);
    assert_eq!(current["receipt"]["revision"], 4);
    assert_eq!(current["receipt"]["actor"]["id"], "browser:browser-a");
    assert_eq!(current["receipt"]["tasks"][0]["review_required"], true);

    complete["request"]["expected_revision"] = serde_json::json!(5);
    let mut empty_evidence = complete.clone();
    empty_evidence["request"]["evidence"] = serde_json::json!([]);
    assert_eq!(
        invoke(&mut runtime, "browser-a", empty_evidence)["code"],
        "invalid_request"
    );
    let completed = invoke(&mut runtime, "browser-a", complete.clone());
    assert_eq!(completed["state"], "ready");
    assert_eq!(completed["revision"], 6);
    assert_eq!(completed["task"]["status"], "completed");
    assert_eq!(
        completed["task"]["completion"]["evidence"],
        complete["request"]["evidence"]
    );
    assert_eq!(
        completed["receipt"]["actor"],
        serde_json::json!({"kind":"user","id":"browser:browser-a"})
    );
    assert_eq!(
        completed["receipt"]["reason"],
        complete["request"]["reason"]
    );
    assert_eq!(
        invoke(&mut runtime, "browser-a", complete.clone()),
        completed
    );
    let mut noop = complete.clone();
    noop["request"]["operation_id"] = serde_json::json!("user-complete-noop");
    noop["request"]["expected_revision"] = serde_json::json!(6);
    let noop_result = invoke(&mut runtime, "browser-a", noop);
    assert_eq!(noop_result["state"], "ready");
    assert_eq!(noop_result["revision"], 7);
    assert_eq!(noop_result["receipt"]["tasks"], serde_json::json!([]));
    let mut reopened = serde_json::json!({"kind":"reopen_pm_request_task", "id":"tab-1::agent-1", "request_id":6,
        "request":{"operation_id":"user-reopen-again", "expected_revision":7, "reason":"Recheck original outcome", "task_id":"synthetic-task"}});
    let pending = invoke(&mut runtime, "browser-a", reopened.clone());
    let saved = fs::read(&state_path).unwrap();
    let replay = invoke(&mut runtime, "browser-a", complete.clone());
    assert_eq!(replay["revision"], 8);
    assert_eq!(replay["task"], pending["task"]);
    assert_eq!(replay["receipt"], completed["receipt"]);
    assert_eq!(
        invoke(&mut runtime, "browser-b", complete.clone())["code"],
        "operation_conflict"
    );
    complete["request"]["reason"] = serde_json::json!("Changed payload");
    assert_eq!(
        invoke(&mut runtime, "browser-a", complete.clone())["code"],
        "operation_conflict"
    );
    complete["request"]["operation_id"] = serde_json::json!("stale-complete");
    assert_eq!(
        invoke(&mut runtime, "browser-a", complete)["code"],
        "conflict"
    );
    reopened["kind"] = serde_json::json!("load_pm_request_task");
    reopened.as_object_mut().unwrap().remove("request");
    reopened["task_id"] = serde_json::json!("synthetic-task");
    reopened["receipt_operation_id"] = serde_json::json!("user-complete");
    assert_eq!(invoke(&mut runtime, "browser-b", reopened), replay);
    assert_eq!(fs::read(&state_path).unwrap(), saved);
}

#[test]
fn pm_request_task_browser_cancel_preserves_audit_and_reconciles_receipts() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = completed_pm_request_task_fixture(&repo);
    let before = store.read().unwrap().unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let invoke = |runtime: &mut AppRuntime, client: &str, wire| {
        pm_request_task_browser_reply(runtime, &context, &tasks, &recorded, client, wire)
    };
    let cancel = serde_json::json!({"kind":"cancel_pm_request_task", "id":"tab-1::agent-1", "request_id":1,
        "request":{"operation_id":"user-cancel", "expected_revision":3, "reason":"Withdraw the request", "task_id":"synthetic-task"}});
    let applied = invoke(&mut runtime, "browser-a", cancel.clone());
    assert_eq!(applied["state"], "ready");
    assert_eq!(applied["revision"], 4);
    assert_eq!(applied["task"]["status"], "cancelled");
    assert!(applied["task"]["completion"].is_null());
    assert_eq!(applied["task"]["review_generation"], 2);
    assert_eq!(applied["receipt"]["action"], "cancel");
    assert_eq!(
        applied["receipt"]["actor"],
        serde_json::json!({"kind":"user","id":"browser:browser-a"})
    );
    assert_eq!(applied["receipt"]["reason"], cancel["request"]["reason"]);
    assert_eq!(invoke(&mut runtime, "browser-a", cancel.clone()), applied);
    let mut stale = cancel.clone();
    stale["request"]["operation_id"] = serde_json::json!("stale-cancel");
    assert_eq!(invoke(&mut runtime, "browser-a", stale)["code"], "conflict");
    assert_eq!(
        invoke(&mut runtime, "browser-b", cancel)["code"],
        "operation_conflict"
    );
    let recovered = invoke(
        &mut runtime,
        "browser-b",
        serde_json::json!({
        "kind":"load_pm_request_task", "id":"tab-1::agent-1", "request_id":2,
        "task_id":"synthetic-task", "receipt_operation_id":"user-cancel"}),
    );
    assert_eq!(recovered, applied);
    let after = store.read().unwrap().unwrap();
    assert_eq!(after.revision, 4);
    assert_eq!(after.sources, before.sources);
    assert_eq!(&after.receipts[..3], &before.receipts);
    assert_eq!(after.receipts.len(), 4);
}

#[test]
fn pm_request_task_browser_keyed_mutations_reject_ambiguous_selectors_and_preserve_receipts() {
    use sha2::Digest;
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (kind, status) in [
        ("cancel_pm_request_task", "cancelled"),
        ("reopen_pm_request_task", "pending"),
        ("complete_pm_request_task", "completed"),
    ] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let store = completed_pm_request_task_fixture(&repo);
        let state_path =
            gwt_core::pm_peer::project_dir(&repo).join("project-state/request-tasks/state.json");
        let initial_bytes = fs::read(&state_path).unwrap();
        let tab = sample_project_tab_with_window_at(
            "tab-1",
            "agent-1",
            repo,
            WindowPreset::Agent,
            WindowProcessStatus::Stopped,
        );
        let (mut runtime, recorded) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
        let context = runtime.test_context();
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let invoke = |runtime: &mut AppRuntime, wire| {
            pm_request_task_browser_reply(runtime, &context, &tasks, &recorded, "browser-a", wire)
        };
        let key = format!("{:x}", sha2::Sha256::digest(b"synthetic-task"));
        let mut cancel = serde_json::json!({"kind":kind, "id":"tab-1::agent-1", "request_id":1,
        "task_key":key, "request":{"operation_id":"key-cancel", "expected_revision":3,
        "reason":"Withdraw the saved request", "task_id":""}});
        if kind == "complete_pm_request_task" {
            cancel["request"]["condition_revision"] = serde_json::json!(1);
            cancel["request"]["review_generation"] = serde_json::json!(1);
            cancel["request"]["evidence"] = serde_json::json!(["synthetic:keyed-completion"]);
        }
        for (key, task_id, code) in [
            ("", "", "invalid_request"),
            (key.as_str(), "synthetic-task", "invalid_request"),
            ("unknown", "", "missing_task"),
        ] {
            let mut invalid = cancel.clone();
            invalid["task_key"] = serde_json::json!(key);
            invalid["request"]["task_id"] = serde_json::json!(task_id);
            assert_eq!(invoke(&mut runtime, invalid)["code"], code);
            assert_eq!(store.read().unwrap().unwrap().revision, 3);
        }
        let mut foreign: serde_json::Value = serde_json::from_slice(&initial_bytes).unwrap();
        foreign["project_key"] = serde_json::json!("foreign-project");
        fs::write(&state_path, serde_json::to_vec(&foreign).unwrap()).unwrap();
        assert_eq!(
            invoke(&mut runtime, cancel.clone())["code"],
            "foreign_project"
        );
        fs::write(
            &state_path,
            br#"{"schema_version":"PRIVATE-KEYED-SENTINEL"}"#,
        )
        .unwrap();
        let unreadable = invoke(&mut runtime, cancel.clone());
        assert_eq!(unreadable["code"], "unreadable_store");
        assert!(!unreadable.to_string().contains("PRIVATE-KEYED-SENTINEL"));
        fs::write(&state_path, initial_bytes).unwrap();
        let applied = invoke(&mut runtime, cancel.clone());
        assert_eq!(applied["state"], "ready");
        assert_eq!(applied["task"]["status"], status);
        assert_eq!(applied["receipt"]["actor"]["id"], "browser:browser-a");
        if kind == "complete_pm_request_task" {
            assert_eq!(applied["receipt"]["action"], "complete");
            assert_eq!(
                applied["task"]["completion"]["evidence"],
                cancel["request"]["evidence"]
            );
        }
        assert_eq!(invoke(&mut runtime, cancel.clone()), applied);
        assert_eq!(store.read().unwrap().unwrap().revision, 4);
        store
            .apply(
                &gwt_core::pm_request_tasks::Actor {
                    kind: gwt_core::pm_request_tasks::ActorKind::User,
                    id: "browser:browser-a".into(),
                },
                &gwt_core::pm_request_tasks::Request {
                    operation_id: "later-cancel".into(),
                    expected_revision: 4,
                    reason: "Later tracking change".into(),
                    action: gwt_core::pm_request_tasks::Action::Cancel {
                        task_id: "synthetic-task".into(),
                    },
                },
            )
            .unwrap();
        let before_retry = fs::read(&state_path).unwrap();
        let retry = invoke(&mut runtime, cancel);
        assert_eq!(retry["revision"], 5);
        assert_eq!(
            retry["task"],
            serde_json::to_value(&store.read().unwrap().unwrap().tasks["synthetic-task"]).unwrap()
        );
        assert_eq!(
            retry["receipt"], applied["receipt"],
            "the original receipt is immutable even when current state advances"
        );
        assert_eq!(fs::read(&state_path).unwrap(), before_retry);
    }
}

#[test]
fn pm_request_task_browser_update_keeps_current_state_separate_from_its_receipt() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = completed_pm_request_task_fixture(&repo);
    let before = store.read().unwrap().unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let invoke = |runtime: &mut AppRuntime, client: &str, wire| {
        pm_request_task_browser_reply(runtime, &context, &tasks, &recorded, client, wire)
    };
    let unchanged = serde_json::json!({"kind":"update_pm_request_task", "id":"tab-1::agent-1", "request_id":1,
        "request":{"operation_id":"user-noop", "expected_revision":3, "reason":"Confirm these conditions",
            "task":before.tasks["synthetic-task"].draft}});
    let applied = invoke(&mut runtime, "browser-a", unchanged.clone());
    assert_eq!(applied["state"], "ready");
    assert_eq!(applied["revision"], 4);
    assert_eq!(applied["task"]["status"], "completed");
    assert_eq!(applied["receipt"]["tasks"], serde_json::json!([]));
    assert_eq!(
        applied["receipt"]["actor"],
        serde_json::json!({"kind":"user","id":"browser:browser-a"})
    );
    assert_eq!(
        invoke(&mut runtime, "browser-a", unchanged.clone()),
        applied
    );
    assert_eq!(store.read().unwrap().unwrap().revision, 4);

    let mut correction = unchanged.clone();
    correction["request"]["operation_id"] = serde_json::json!("user-correction");
    correction["request"]["expected_revision"] = serde_json::json!(4);
    correction["request"]["reason"] = serde_json::json!("Restore the original outcome");
    correction["request"]["task"]["purpose"] =
        serde_json::json!("Verify the full original outcome");
    let corrected = invoke(&mut runtime, "browser-a", correction.clone());
    assert_eq!(corrected["state"], "ready");
    assert_eq!(corrected["revision"], 5);
    assert_eq!(corrected["task"]["status"], "pending");
    assert_eq!(corrected["task"]["condition_revision"], 2);
    assert_eq!(corrected["task"]["review_generation"], 2);
    assert_eq!(corrected["task"]["review_required"], true);
    assert!(corrected["task"]["completion"].is_null());
    assert_eq!(corrected["receipt"]["action"], "update");
    assert_eq!(
        corrected["receipt"]["reason"],
        correction["request"]["reason"]
    );
    let saved = store.read().unwrap().unwrap();
    assert_eq!(saved.sources, before.sources);
    assert_eq!(&saved.receipts[..3], &before.receipts);
    assert_eq!(saved.receipts.len(), 5);

    let replay = invoke(&mut runtime, "browser-a", unchanged.clone());
    assert_eq!(replay["revision"], 5);
    assert_eq!(replay["task"], corrected["task"]);
    assert_eq!(replay["receipt"], applied["receipt"]);
    assert_eq!(replay["receipt"]["revision"], 4);
    correction["request"]["reason"] = serde_json::json!("Different content for the same operation");
    assert_eq!(
        invoke(&mut runtime, "browser-a", correction.clone())["code"],
        "operation_conflict"
    );
    correction["request"]["operation_id"] = serde_json::json!("stale-update");
    assert_eq!(
        invoke(&mut runtime, "browser-a", correction)["code"],
        "conflict"
    );
    assert_eq!(
        invoke(&mut runtime, "browser-b", unchanged)["code"],
        "operation_conflict"
    );
    let recovered = invoke(
        &mut runtime,
        "browser-b",
        serde_json::json!({
        "kind":"load_pm_request_task", "id":"tab-1::agent-1", "request_id":2,
        "task_id":"synthetic-task", "receipt_operation_id":"user-noop"}),
    );
    assert_eq!(recovered, replay);
    assert_eq!(store.read().unwrap().unwrap(), saved);
}

#[test]
fn pm_request_task_browser_refuses_foreign_windows_before_private_store_access() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    let foreign = temp.path().join("foreign");
    for path in [&repo, &foreign] {
        fs::create_dir_all(path).unwrap();
        init_repo(path);
    }
    completed_pm_request_task_fixture(&repo);
    let state_path =
        gwt_core::pm_peer::project_dir(&repo).join("project-state/request-tasks/state.json");
    let tabs = vec![
        sample_project_tab_with_window_at(
            "tab-1",
            "agent-1",
            repo,
            WindowPreset::Agent,
            WindowProcessStatus::Stopped,
        ),
        sample_project_tab_with_window_at(
            "tab-foreign",
            "agent-1",
            foreign.clone(),
            WindowPreset::Agent,
            WindowProcessStatus::Stopped,
        ),
    ];
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), tabs, Some("tab-1"));
    let context = runtime.test_context();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let invoke = |runtime: &mut AppRuntime, client: &str, wire| {
        pm_request_task_browser_reply(runtime, &context, &tasks, &recorded, client, wire)
    };
    let read = serde_json::json!({"kind":"load_pm_request_task", "id":"tab-1::agent-1", "request_id":1, "task_id":"missing-task"});
    let missing = invoke(&mut runtime, "browser-a", read.clone());
    assert_eq!(missing["state"], "error");
    assert_eq!(missing["code"], "missing_task");
    assert_eq!(missing["current_revision"], 3);

    let foreign_context = runtime.project_context("tab-foreign").unwrap();
    let mut absent_read = read.clone();
    absent_read["id"] = serde_json::json!("tab-foreign::agent-1");
    let absent = pm_request_task_browser_reply(
        &mut runtime,
        &foreign_context,
        &tasks,
        &recorded,
        "browser-b",
        absent_read,
    );
    assert_eq!(absent["state"], "error");
    assert_eq!(absent["code"], "missing_task");

    fs::write(&state_path, b"corrupt task fixture").unwrap();
    for (id, code) in [
        ("tab-foreign::agent-1", "foreign_project"),
        ("unknown-window", "unauthorized"),
    ] {
        for mut wire in [
            read.clone(),
            serde_json::json!({"kind":"load_pm_request_task", "id":"tab-1::agent-1",
                "request_id":8, "task_key":"0".repeat(64)}),
            serde_json::json!({"kind":"reopen_pm_request_task", "id":"tab-1::agent-1", "request_id":2,
            "request":{"operation_id":"foreign-reopen", "expected_revision":3, "reason":"Synthetic foreign request", "task_id":"synthetic-task"}}),
            serde_json::json!({"kind":"cancel_pm_request_task", "id":"tab-1::agent-1", "request_id":3,
            "request":{"operation_id":"foreign-cancel", "expected_revision":3, "reason":"Synthetic foreign request", "task_id":"synthetic-task"}}),
            serde_json::json!({"kind":"complete_pm_request_task", "id":"tab-1::agent-1", "request_id":5,
            "request":{"operation_id":"foreign-complete", "expected_revision":3, "reason":"Synthetic foreign request", "task_id":"synthetic-task",
                "condition_revision":1,"review_generation":1,"evidence":["synthetic:outcome"]}}),
            serde_json::json!({"kind":"update_pm_request_task", "id":"tab-1::agent-1", "request_id":4,
            "request":{"operation_id":"foreign-update", "expected_revision":3, "reason":"Synthetic foreign request",
                "task":{"id":"synthetic-task","title":"Changed","purpose":"Changed","completion_conditions":["Outcome"],
                    "issue_numbers":[],"goal_ids":[],"assignee":null}}}),
        ] {
            wire["id"] = serde_json::json!(id);
            let rejected = invoke(&mut runtime, "browser-a", wire);
            assert_eq!(rejected["state"], "error");
            assert_eq!(rejected["code"], code);
            assert!(rejected["current_revision"].is_null());
            assert_eq!(rejected["recovery_operation"], "load_pm_request_task");
        }
    }
    let unreadable = invoke(&mut runtime, "browser-a", read);
    assert_eq!(unreadable["state"], "error");
    assert_eq!(unreadable["code"], "unreadable_store");
    assert!(unreadable["current_revision"].is_null());
    assert_eq!(unreadable["recovery_operation"], "load_pm_request_task");
    assert_eq!(fs::read(&state_path).unwrap(), b"corrupt task fixture");
    assert!(!gwt_core::pm_peer::project_dir(&foreign)
        .join("project-state/request-tasks")
        .exists());

    let scope = gwt::project_transport::ClientScope::Project(context.project_key.clone());
    runtime.tabs.retain(|tab| tab.id != "tab-1");
    for wire in [
        serde_json::json!({"kind":"load_pm_request_task", "id":"tab-1::agent-1", "request_id":3, "task_id":"synthetic-task"}),
        serde_json::json!({"kind":"load_pm_request_task", "id":"tab-1::agent-1",
            "request_id":8, "task_key":"0".repeat(64)}),
        serde_json::json!({"kind":"reopen_pm_request_task", "id":"tab-1::agent-1", "request_id":4,
            "request":{"operation_id":"closed-project-reopen", "expected_revision":3, "reason":"Synthetic closed project request", "task_id":"synthetic-task"}}),
        serde_json::json!({"kind":"cancel_pm_request_task", "id":"tab-1::agent-1", "request_id":5,
            "request":{"operation_id":"closed-project-cancel", "expected_revision":3, "reason":"Synthetic closed project request", "task_id":"synthetic-task"}}),
        serde_json::json!({"kind":"complete_pm_request_task", "id":"tab-1::agent-1", "request_id":7,
            "request":{"operation_id":"closed-project-complete", "expected_revision":3, "reason":"Synthetic closed project request", "task_id":"synthetic-task",
                "condition_revision":1,"review_generation":1,"evidence":["synthetic:outcome"]}}),
        serde_json::json!({"kind":"update_pm_request_task", "id":"tab-1::agent-1", "request_id":6,
            "request":{"operation_id":"closed-project-update", "expected_revision":3, "reason":"Synthetic closed project request",
                "task":{"id":"synthetic-task","title":"Changed","purpose":"Changed","completion_conditions":["Outcome"],
                    "issue_numbers":[],"goal_ids":[],"assignee":null}}}),
    ] {
        let request_id = wire["request_id"].clone();
        let id = wire["id"].clone();
        let replies = runtime.handle_frontend_event_in_scope(
            "browser-a".into(),
            serde_json::from_value(wire).expect("closed project task request"),
            &scope,
        );
        assert_eq!(
            replies.len(),
            1,
            "a closed project still receives a correlated refusal"
        );
        assert!(
            matches!(&replies[0].target, DispatchTarget::Client(client) if client == "browser-a")
        );
        let reply = serde_json::to_value(&replies[0].event).unwrap();
        assert_eq!(reply["kind"], "pm_request_task");
        assert_eq!(reply["id"], id);
        assert_eq!(reply["request_id"], request_id);
        assert_eq!(reply["result"]["state"], "error");
        assert_eq!(reply["result"]["code"], "foreign_project");
        assert!(reply["result"]["current_revision"].is_null());
        assert_eq!(
            reply["result"]["recovery_operation"],
            "load_pm_request_task"
        );
        assert_eq!(fs::read(&state_path).unwrap(), b"corrupt task fixture");
    }
}

#[test]
fn pm_process_refresh_replaces_prior_fresh_when_git_root_inspection_fails() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("not-a-git-repository");
    fs::create_dir_all(&repo).expect("non-Git project directory");
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        prefs.worktree_freshness = Some(gwt::pm_registry::PmWorktreeFreshness {
            state: gwt::pm_registry::PmWorktreeFreshnessState::Fresh,
            base_ref: "origin/develop".to_string(),
            head_sha: Some("stale-fresh-sentinel".to_string()),
            target_sha: Some("stale-fresh-sentinel".to_string()),
            behind: Some(0),
            target_observation: gwt::pm_registry::PmWorktreeTargetObservation::Fresh,
            checked_at: "2026-08-29T00:00:00Z".to_string(),
            failure_stage: None,
            failure_reason: None,
        });
    })
    .expect("seed prior Fresh state");

    gwt::pm_registry::refresh_pm_worktree_for_repo_path(&repo)
        .expect_err("Git-root inspection must fail for a non-Git project");

    let freshness = gwt::pm_registry::load_pm_prefs(&prefs_path)
        .expect("reload PM prefs")
        .worktree_freshness
        .expect("inspection failure freshness");
    assert_eq!(
        freshness.state,
        gwt::pm_registry::PmWorktreeFreshnessState::Unknown
    );
    assert_eq!(
        freshness.failure_stage,
        Some(gwt::pm_registry::PmWorktreeRefreshFailureStage::Inspect)
    );
    assert_eq!(
        freshness.target_observation,
        gwt::pm_registry::PmWorktreeTargetObservation::Unavailable
    );
}

#[cfg(unix)]
#[test]
fn pm_ensure_fresh_spawn_rejects_symlinked_scratch_dir() {
    use std::os::unix::fs::symlink;

    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let scratch = gwt::pm_registry::pm_scratch_dir_for_repo_path(&repo);
    fs::create_dir_all(scratch.parent().expect("project-state parent"))
        .expect("create project-state");
    let external = temp.path().join("external-scratch");
    fs::create_dir_all(&external).expect("create external scratch target");
    symlink(&external, &scratch).expect("symlink PM scratch root");
    let original_target = fs::read_link(&scratch).expect("read scratch symlink target");
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        prefs.worktree_freshness = Some(gwt::pm_registry::PmWorktreeFreshness {
            state: gwt::pm_registry::PmWorktreeFreshnessState::Fresh,
            base_ref: "origin/develop".to_string(),
            head_sha: Some("stale-fresh-sentinel".to_string()),
            target_sha: Some("stale-fresh-sentinel".to_string()),
            behind: Some(0),
            target_observation: gwt::pm_registry::PmWorktreeTargetObservation::Fresh,
            checked_at: "2026-08-29T00:00:00Z".to_string(),
            failure_stage: None,
            failure_reason: None,
        });
    })
    .expect("seed prior Fresh state");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);

    drain_pm_worktree_preparation(&mut runtime, &recorded_events);

    assert!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .is_empty(),
        "a symlinked scratch root must stop PM spawn"
    );
    assert!(runtime
        .project_state(&runtime.test_context())
        .unwrap()
        .pending_pm_launches
        .is_empty());
    assert!(fs::symlink_metadata(&scratch)
        .expect("scratch symlink metadata")
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_link(&scratch).expect("scratch symlink remains"),
        original_target
    );
    assert!(
        fs::read_dir(&external)
            .expect("external scratch target")
            .next()
            .is_none(),
        "spawn refusal must not create notes through the external target"
    );
    let freshness = gwt::pm_registry::load_pm_prefs(&prefs_path)
        .expect("reload PM prefs")
        .worktree_freshness
        .expect("preflight failure must replace prior Fresh state");
    assert_ne!(
        freshness.state,
        gwt::pm_registry::PmWorktreeFreshnessState::Fresh,
        "a rejected scratch preflight must not leave a stale Fresh claim"
    );
    assert_eq!(
        freshness.failure_stage,
        Some(gwt::pm_registry::PmWorktreeRefreshFailureStage::ScratchMigration)
    );
}

#[cfg(unix)]
#[test]
fn pm_ensure_fresh_spawn_rejects_symlinked_project_state_dir() {
    use std::os::unix::fs::symlink;

    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let project_state = gwt_core::paths::gwt_project_dir_for_repo_path(&repo).join("project-state");
    fs::create_dir_all(project_state.parent().expect("project directory"))
        .expect("create project directory");
    let external = temp.path().join("external-project-state");
    fs::create_dir_all(&external).expect("create external project-state target");
    symlink(&external, &project_state).expect("symlink project-state");
    let original_target = fs::read_link(&project_state).expect("read project-state target");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);

    drain_pm_worktree_preparation(&mut runtime, &recorded_events);

    assert!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .is_empty(),
        "a symlinked project-state directory must stop PM spawn"
    );
    assert!(runtime
        .project_state(&runtime.test_context())
        .unwrap()
        .pending_pm_launches
        .is_empty());
    assert!(fs::symlink_metadata(&project_state)
        .expect("project-state symlink metadata")
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_link(&project_state).expect("project-state symlink remains"),
        original_target
    );
    assert!(
        !external.join("pm-scratch").exists(),
        "spawn refusal must not create scratch through the external target"
    );
}

/// SPEC-3431 FR-021: "停止中・未起動でもボタンは押下可能で、押下すると起動
/// （または resume）する" — an explicit click must start the PM even when
/// auto-start is opted out. `auto_start` governs the automatic ensure on
/// project open (FR-002); it is not a lock on the user's own actions, and
/// treating it as one leaves the launcher and the Restart button silently
/// dead with no way back short of editing agents.json by hand.
#[test]
fn explicit_pm_actions_start_the_pm_even_when_auto_start_is_opted_out() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    disable_pm_auto_start(&repo);

    // The project-open path stays suppressed (FR-002).
    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);
    assert!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .is_empty(),
        "the automatic ensure must still honour the opt-out"
    );

    // The launcher click does not.
    runtime.handle_frontend_event("client-1".to_string(), FrontendEvent::OpenPmAgent {});

    drain_pm_worktree_preparation(&mut runtime, &recorded_events);

    assert_eq!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .len(),
        1,
        "an explicit PM launcher click must start the PM"
    );
}

/// The first project of a new user is converted after it opens; its PM waited
/// for that and used to stay away until the project was opened again.
#[test]
fn the_pm_starts_once_the_repository_is_converted() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let mut tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    tab.migration_pending = true;
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let windows = |runtime: &AppRuntime| {
        let tab = runtime.tab("tab-1").expect("tab");
        tab.workspace.persisted().windows.len()
    };
    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);
    assert_eq!(
        windows(&runtime),
        0,
        "nothing starts before it is converted"
    );

    let context = runtime.project_context("tab-1").expect("project context");
    let events = runtime.handle_migration_done(&context, &repo);
    // The new incarnation has no view; the page that is open is asked again.
    let (client, generation, nonce) = events
        .iter()
        .find_map(|event| match (&event.target, &event.event) {
            (
                DispatchTarget::Client(client),
                BackendEvent::ProjectViewChallenge {
                    generation, nonce, ..
                },
            ) => Some((client.clone(), *generation, nonce.clone())),
            _ => None,
        })
        .expect("the open page is asked for its view");
    let migrated = runtime.project_context("tab-1").expect("migrated context");
    runtime.accept_project_view_ready(&migrated, &client, generation, &nonce, "page");
    drain_pm_worktree_preparation(&mut runtime, &recorded_events);
    assert_eq!(windows(&runtime), 1);
}

#[test]
fn pm_codex_hook_trust_uses_runtime_paths_and_relative_codex_home() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&temp.path().join("repo"));
    fs::create_dir_all(&worktree).unwrap();
    let runtime = worktree.parent().unwrap().join("runtime");
    let codex_home = runtime.join("codex-state");
    fs::create_dir_all(&codex_home).unwrap();
    gwt_skills::generate_codex_hooks(&runtime).unwrap();
    let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .working_dir(&worktree)
        .build();
    config
        .env_vars
        .insert("CODEX_HOME".into(), "codex-state".into());
    let report = super::super::maybe_register_codex_managed_hook_trust_for_launch(
        &temp.path().join("missing-config.toml"),
        &worktree,
        &config,
        None,
        gwt_skills::CodexHookDiscoveryMode::Both,
        None,
    )
    .unwrap()
    .expect("PM hook trust resolves CODEX_HOME relative to the provider cwd");
    assert!(!report.trusted_entries.is_empty());
    let trusted: toml::Value =
        toml::from_str(&fs::read_to_string(codex_home.join("config.toml")).unwrap()).unwrap();
    assert_every_codex_hook_is_trusted(&trusted, &runtime.join(".codex/hooks.json"));
    assert!(!worktree.join("codex-state").exists());
}

/// SPEC-4486 AC-5a: provider discovery is isolated while project data and
/// canonical Session identity remain available on fresh and resumed launches.
#[test]
fn pm_process_launch_isolates_discovery_and_keeps_project_data_readable() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let fake_codex = write_fake_codex(temp.path());
    let _path = prepend_tool_parent_to_path(&fake_codex);
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = create_detached_pm_worktree_fixture(&repo);
    fs::write(worktree.join("AGENTS.md"), "PROJECT_POLICY_DATA").unwrap();
    fs::write(worktree.join("source.rs"), "PROJECT_SOURCE_DATA").unwrap();
    fs::create_dir_all(worktree.join(".codex")).unwrap();
    fs::write(worktree.join(".codex/config.toml"), "project_marker = true").unwrap();
    let runtime_dir = worktree.parent().unwrap().join("runtime");
    let sessions = gwt_core::paths::gwt_sessions_dir();
    fs::create_dir_all(&sessions).unwrap();
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let mut prefs = gwt::pm_registry::PmPrefs::default();
    prefs.settings.launch_profile = Some(gwt::pm_registry::PmLaunchProfile {
        agent_id: "codex".into(),
        model: None,
        reasoning: None,
        version: None,
        codex_speed: None,
        fast_mode: None,
    });
    gwt::pm_registry::save_pm_prefs(&prefs_path, &prefs).unwrap();
    let mut previous = None;
    for resumed in [false, true] {
        let mut config = if let Some(session) = previous.as_ref() {
            super::super::launch_config_from_persisted_session(session)
        } else {
            AppRuntime::pm_launch_config(
                &worktree,
                &gwt::pm_registry::PmLaunchProfile {
                    codex_speed: None,
                    fast_mode: None,
                    agent_id: "codex".into(),
                    model: None,
                    reasoning: None,
                    version: None,
                }
                .for_project_manager("codex", None),
            )
        };
        assert_eq!(config.working_dir.as_deref(), Some(worktree.as_path()));
        config.command = fake_codex.display().to_string();
        let codex_home = temp.path().join("codex-state");
        fs::create_dir_all(&codex_home).unwrap();
        config
            .env_vars
            .insert("CODEX_HOME".into(), codex_home.display().to_string());
        let prepared = gwt::project_runtime::test_support::PreparedPmLaunchFixture::prepare(
            gwt::project_runtime::launch::AgentLaunchInput {
                sessions_dir: sessions.clone(),
                project_root: repo.display().to_string(),
                window_id: "tab-1::pm-isolation".into(),
                config,
                profile_config_path: temp.path().join("missing-config.toml"),
                agent_capability_issuer: None,
                prepared_manual_launch_claim: None,
                scheduler_trust_candidate: None,
                scheduler_launch: false,
                pm_restore_prior: None,
            },
            previous.as_ref(),
        )
        .expect("successful PM process preparation");
        let completion = &prepared.completion;
        assert_eq!(
            completion.0.cwd.as_deref(),
            Some(runtime_dir.as_path()),
            "resume={resumed}"
        );
        assert_eq!(completion.4, worktree);
        let known: toml::Value =
            toml::from_str(&fs::read_to_string(codex_home.join("config.toml")).unwrap()).unwrap();
        let room = dunce::canonicalize(&runtime_dir).unwrap();
        assert_eq!(
            known["projects"]
                .as_table()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            [room.to_str().unwrap()],
            "Codex starts knowing the Project Manager's folder, and no other"
        );
        assert_eq!(
            completion.0.env.get("GWT_PROJECT_ROOT"),
            Some(&worktree.display().to_string())
        );
        let mut session =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", completion.1))).unwrap();
        assert_eq!(session.worktree_path, worktree);
        assert_eq!(session.project_state_root.as_deref(), Some(repo.as_path()));
        assert_eq!(
            session.session_mode,
            if resumed {
                gwt_agent::SessionMode::Resume
            } else {
                gwt_agent::SessionMode::Normal
            }
        );
        assert!(!runtime_dir.join("AGENTS.md").exists());
        assert!(!runtime_dir.join(".codex/config.toml").exists());
        let project = PathBuf::from(&completion.0.env["GWT_PROJECT_ROOT"]);
        assert_eq!(
            fs::read_to_string(project.join("AGENTS.md")).unwrap(),
            "PROJECT_POLICY_DATA"
        );
        assert_eq!(
            fs::read_to_string(project.join("source.rs")).unwrap(),
            "PROJECT_SOURCE_DATA"
        );
        session.agent_session_id = Some("pm-isolation-resume".into());
        session.save(&sessions).unwrap();
        let session = prepared
            .retire_unspawned(&repo, &sessions, &session)
            .expect("exact prepared-only PM cleanup before Resume");
        gwt::pm_registry::try_register_pm(
            &prefs_path,
            gwt::pm_registry::PmRegistration {
                session_id: session.id.clone(),
                agent_id: "codex".into(),
                worktree_path: worktree.to_string_lossy().into_owned(),
                created_at: Some(session.created_at.to_rfc3339()),
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .expect("registered original PM conversation");
        previous = Some(session);
    }
}

/// SPEC-1921 AS-1921-D: legacy Monitor selectors do not reach the launch;
/// reading them does not rewrite the saved candidate pool.
#[test]
fn monitor_stored_version_selector_is_ignored_without_rewriting_the_profile() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let path = temp.path().join("issue-monitor.json");
    for version in ["latest", "0.121.0"] {
        let mut profile = codex_scheduler_launch_profile();
        profile.version = Some(version.into());
        let prefs = gwt::SchedulerPrefs {
            launch_profile: Some(profile),
            ..Default::default()
        };
        gwt::save_scheduler_prefs(&path, &prefs).expect("save profile");
        let before = fs::read(&path).expect("profile bytes");
        let loaded = gwt::load_scheduler_prefs(&path).expect("load profile");
        let previous =
            gwt::LaunchWizardPreviousProfiles::from_profile(loaded.launch_profile.map(Into::into));
        let mut wizard = sample_ready_agent_launch_wizard_session("tab-1", temp.path()).wizard;
        wizard.apply_hydration(gwt::LaunchWizardHydration {
            selected_branch: None,
            normalized_branch_name: "feature/demo".into(),
            worktree_path: Some(temp.path().to_path_buf()),
            quick_start_root: temp.path().to_path_buf(),
            docker_context: None,
            docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: Some(previous),
            open_branch_candidates: Vec::new(),
        });
        wizard.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".into(),
        });
        let config = wizard.build_launch_config().expect("launch config");
        assert_eq!(config.command, "codex");
        assert_eq!(config.tool_version, None);
        assert!(!config.args.iter().any(|arg| arg.contains("@openai/codex@")));
        assert_eq!(fs::read(&path).expect("unchanged profile"), before);
    }
}

#[test]
fn pm_launch_config_reads_a_stored_version_selector_as_installed() {
    let worktree = std::path::Path::new("/tmp/pm-worktree");
    for (agent_id, version, command) in [
        ("grok", "latest", "grok"),
        ("grok", "1.0.3", "grok"),
        ("codex", "0.121.0", "codex"),
    ] {
        let config = AppRuntime::pm_launch_config(
            worktree,
            &gwt::pm_registry::PmLaunchProfile {
                codex_speed: None,
                fast_mode: None,
                agent_id: agent_id.to_string(),
                model: None,
                reasoning: None,
                version: Some(version.to_string()),
            },
        );
        assert_eq!(config.command, command, "{:?}", config.args);
        assert!(
            config
                .args
                .iter()
                .all(|arg| !arg.ends_with(&format!("@{version}"))),
            "the stored selector must not reach the launch: {:?}",
            config.args
        );
        assert_eq!(config.tool_version, None, "{agent_id}@{version}");
    }
}

/// SPEC-3431 FR-026: a fresh project has no profile and must still start, and
/// a configured one must actually reach the launch.
#[test]
fn pm_launch_config_resolves_the_configured_agent_and_defaults_on_a_fresh_project() {
    let worktree = std::path::Path::new("/tmp/pm-worktree");

    let default_config = AppRuntime::pm_launch_config(
        worktree,
        &gwt::pm_registry::PmLaunchProfile::default_profile(),
    );
    assert_eq!(default_config.agent_id, gwt_agent::AgentId::ClaudeCode);
    assert_eq!(default_config.model, None);
    assert!(default_config.suppress_execution_control);
    assert!(default_config.args.iter().any(|arg| arg == "$gwt-pm"));

    let configured = AppRuntime::pm_launch_config(
        worktree,
        &gwt::pm_registry::PmLaunchProfile {
            codex_speed: None,
            fast_mode: None,
            agent_id: "codex".to_string(),
            model: Some("gpt-5.1-codex-max".to_string()),
            reasoning: Some("high".to_string()),
            version: None,
        },
    );
    assert_eq!(configured.agent_id, gwt_agent::AgentId::Codex);
    assert_eq!(configured.model.as_deref(), Some("gpt-5.1-codex-max"));
    assert_eq!(configured.reasoning_level.as_deref(), Some("high"));
    assert!(configured.suppress_execution_control);

    let grok = AppRuntime::pm_launch_config(
        worktree,
        &gwt::pm_registry::PmLaunchProfile {
            codex_speed: None,
            fast_mode: None,
            agent_id: "grok".to_string(),
            model: Some("DefaultXL".to_string()),
            reasoning: Some("xhigh".to_string()),
            version: None,
        },
    );
    assert_eq!(grok.agent_id, gwt_agent::AgentId::GrokBuild);
    assert_eq!(grok.model.as_deref(), Some("DefaultXL"));
    assert_eq!(grok.reasoning_level.as_deref(), Some("xhigh"));
    assert_eq!(
        grok.args
            .windows(2)
            .filter(|pair| pair[0] == "--model" && pair[1] == "DefaultXL")
            .count(),
        1
    );
    assert_eq!(
        grok.args
            .windows(2)
            .filter(|pair| pair[0] == "--effort" && pair[1] == "xhigh")
            .count(),
        1
    );
    assert!(grok.args.iter().any(|arg| arg == "$gwt-pm"));

    // These open no skill by `$name` and take no bare first prompt.
    for (command, agent_id, option) in [
        ("opencode", gwt_agent::AgentId::OpenCode, Some("--prompt")),
        ("openclaw", gwt_agent::AgentId::OpenClaw, Some("--message")),
        ("hermes", gwt_agent::AgentId::Hermes, None),
    ] {
        let profile = gwt::pm_registry::PmLaunchProfile {
            agent_id: command.to_string(),
            ..gwt::pm_registry::PmLaunchProfile::default()
        };
        let mut config = AppRuntime::pm_launch_config(worktree, &profile);
        assert_eq!(config.agent_id, agent_id);
        let prompt = gwt::pm_registry::pm_bootstrap_prompt(&agent_id);
        assert!(gwt::pm_registry::is_pm_bootstrap_prompt(prompt));
        let moved = gwt::pm_registry::pm_handover_prompt(&agent_id, "Codex", "session-1", false);
        assert!(moved.starts_with(prompt) && gwt::pm_registry::is_pm_bootstrap_prompt(&moved));
        assert!(moved.contains("`pm.plan.status`"));
        let over_all = gwt::pm_registry::pm_handover_prompt(&agent_id, "Codex", "session-1", true);
        assert!(over_all.contains("`pm.projects`") && !over_all.contains("`pm.plan.status`"));
        assert!(prompt.contains("`gwt-pm` skill"));
        let given = |config: &gwt_agent::LaunchConfig| match option {
            Some(option) => config.args.windows(2).any(|pair| pair == [option, prompt]),
            None => {
                config
                    .env_vars
                    .get(gwt_agent::HERMES_INITIAL_PROMPT_ENV)
                    .map(String::as_str)
                    == Some(prompt)
            }
        };
        assert!(given(&config), "{command}: {:?}", config.args);
        config.remove_initial_prompt(prompt);
        assert!(!given(&config));
        assert!(!config.args.iter().any(|arg| Some(arg.as_str()) == option));
    }
}

/// SPEC-3431 FR-119/FR-120 / T-484: selecting Grok is a durable PM profile,
/// including the free-text model and reasoning effort that the next launch
/// must receive. Existing unsupported providers remain rejected by the
/// neighboring regression test.
#[test]
fn set_pm_launch_profile_accepts_grok_and_persists_model_and_reasoning() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(&worktree).unwrap();
    let selected_member = gwt::agent_registry::reserve_new_pm_member(
        &repo,
        &runtime.sessions_dir,
        &worktree,
        "profile-test-reservation",
    )
    .unwrap()
    .member
    .agent_member_id;

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetPmLaunchProfile {
            project_key: Some(gwt_core::paths::project_scope_hash(&repo).to_string()),
            member_id: Some(selected_member.clone()),
            request_id: Some("profile-fixture".into()),
            expected_profile_revision: Some(gwt::pm_registry::pm_profile_revision(
                &gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(
                    &repo,
                ))
                .unwrap(),
            )),
            codex_speed: None,
            fast_mode: None,
            agent_id: "grok".to_string(),
            model: Some("  grok-4.20-beta  ".to_string()),
            reasoning: Some("  xhigh  ".to_string()),
        },
    );

    assert!(events.iter().any(|event| matches!(&event.event, BackendEvent::PmLaunchProfileResult {
        project_key, member_id: Some(member), request_id: Some(request), success: true,
        profile_revision: Some(_), profile: Some(_), ..
    } if project_key == gwt_core::paths::project_scope_hash(&repo).as_str() && member == &selected_member && request == "profile-fixture")));
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let profile = gwt::pm_registry::load_pm_prefs(&prefs_path)
        .expect("load PM prefs")
        .settings
        .launch_profile
        .expect("Grok PM profile must be persisted");
    assert_eq!(profile.agent_id, "grok");
    assert_eq!(profile.model.as_deref(), Some("grok-4.20-beta"));
    assert_eq!(profile.reasoning.as_deref(), Some("xhigh"));
}

/// SPEC-3431 FR-121 / T-484: configured and running launch identities are
/// deliberately independent. A changed profile is pending restart until the
/// live pane's agent, model, and reasoning all match the configured values.
#[test]
fn pm_status_projects_configured_and_running_agent_model_and_reasoning() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1".to_string();
    let mut active = sample_active_agent_session("tab-1", &window_id);
    active.session_id = "pm-session-live".to_string();
    active.agent_id = "claude".to_string();
    active.display_name = "Claude Code".to_string();
    runtime.active_agent_sessions.insert(window_id, active);

    let mut running = gwt_agent::Session::new(&repo, "pm", gwt_agent::AgentId::ClaudeCode);
    running.id = "pm-session-live".to_string();
    running.model = Some("claude-opus-4-1".to_string());
    running.reasoning_level = Some("high".to_string());
    running
        .save(&runtime.sessions_dir)
        .expect("save live PM session launch identity");

    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        prefs.settings.launch_profile = Some(gwt::pm_registry::PmLaunchProfile {
            codex_speed: None,
            fast_mode: None,
            agent_id: "codex".to_string(),
            model: Some("gpt-5.6".to_string()),
            reasoning: Some("xhigh".to_string()),
            version: None,
        });
    })
    .expect("configure the next PM launch");
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &repo),
        |_| false,
    )
    .expect("register the live PM");

    let status = serde_json::to_value(runtime.pm_status_event(&runtime.test_context()))
        .expect("serialize PM status");
    assert_eq!(status["configured_agent_id"], "codex");
    assert_eq!(status["configured_model"], "gpt-5.6");
    assert_eq!(status["configured_reasoning"], "xhigh");
    assert_eq!(status["running_agent_id"], "claude");
    assert_eq!(status["running_model"], "claude-opus-4-1");
    assert_eq!(status["running_reasoning"], "high");
    assert_eq!(status["is_running"], true);
    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).unwrap();
    let mut stale_registration = prefs.registration.clone().unwrap();
    stale_registration.session_id = "replaced-pm-session".into();
    let stale = serde_json::to_value(
        gwt::project_runtime::pm_delivery::pm_status_from_launch_prefs(
            &runtime.sessions_dir,
            &repo,
            &prefs,
            Some(&stale_registration),
        ),
    )
    .unwrap();
    assert!(stale["running_session_id"].is_null());
    assert!(stale["running_member_id"].is_null());
    assert!(stale["running_agent_id"].is_null());
    assert_eq!(stale["configured_agent_id"], "codex");
}

#[test]
fn pm_launch_config_exports_project_state_scratch_dir() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempdir().expect("gwt home");
    let _gwt_home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo fixture");
    init_repo(&repo);
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(&worktree).expect("create canonical PM worktree fixture");
    let scratch = gwt::pm_registry::pm_scratch_dir_for_repo_path(&repo);
    assert!(
        !scratch.starts_with(&worktree),
        "PM scratch must live outside the disposable PM worktree"
    );

    for agent_id in ["claude", "codex"] {
        let config = AppRuntime::pm_launch_config(
            &worktree,
            &gwt::pm_registry::PmLaunchProfile {
                codex_speed: None,
                fast_mode: None,
                agent_id: agent_id.to_string(),
                model: None,
                reasoning: None,
                version: None,
            },
        );
        assert_eq!(
            config.env_vars.get("GWT_PM_SCRATCH_DIR").map(PathBuf::from),
            Some(scratch.clone()),
            "{agent_id} PM launch must receive the canonical project-state scratch path"
        );
    }
}

/// SPEC-3431 FR-012 / FR-026 (2026-08-06 ユーザー裁定): the PM runs unattended
/// — it subscribes, reconciles, registers Issues, and instructs launches with
/// no user present. A permission prompt in that loop is a deadlock nobody is
/// watching, so the PM always launches with permissions skipped. This mirrors
/// `force_skip_permissions_for_autonomous` on Issues' own
/// unattended launches; it is not a per-project choice, because a PM that can
/// be configured into a hang is a PM that will eventually hang.
#[test]
fn pm_launch_config_always_skips_permissions() {
    let worktree = std::path::Path::new("/tmp/pm-worktree");
    // Assert the argv, not just the flag: setting `skip_permissions` without
    // it reaching the command line would leave the PM prompting anyway.
    for (agent_id, expected_arg) in [
        ("claude", "--dangerously-skip-permissions"),
        ("codex", "--yolo"),
    ] {
        let profile = gwt::pm_registry::PmLaunchProfile {
            codex_speed: None,
            fast_mode: None,
            agent_id: agent_id.to_string(),
            model: None,
            reasoning: None,
            version: None,
        };
        let config = AppRuntime::pm_launch_config(worktree, &profile);
        assert!(
            config.skip_permissions,
            "the resident PM must never stop on a permission prompt ({agent_id})"
        );
        assert!(
            config.args.iter().any(|arg| arg == expected_arg),
            "{agent_id} must launch with {expected_arg}; got {:?}",
            config.args
        );
    }
}

#[test]
fn pm_ensure_resumes_stale_registration_conversation() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    // AS5 / FR-003: a dead PM with a materializable session resumes the same
    // conversation instead of spawning a fresh PM.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let mut session = gwt_agent::Session::new(repo.clone(), "work", gwt_agent::AgentId::ClaudeCode);
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.restore_window_on_startup = true;
    session.save(&runtime.sessions_dir).expect("save session");

    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture(&session.id, &repo),
        |_| false,
    )
    .expect("seed stale registration");

    let events =
        runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);

    assert!(!events.is_empty(), "stale PM resumes");
    let windows = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .clone();
    assert_eq!(windows.len(), 1, "resume spawns exactly one PM pane");
    assert_eq!(windows[0].preset, WindowPreset::Agent);
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .len(),
        1,
        "resumed launch still registers the successor session at completion"
    );
}

/// Issue #4375: the stale-registration resume must still record its successor
/// for PM registration. The synchronous path marked the new pane in the ensure
/// call, immediately after `spawn_restored_agent_session` returned. Once that
/// resume waits on an off-loop worktree preparation there is no pane to mark at
/// that moment, so the marking has to travel with the continuation — otherwise
/// launch completion never rewrites `agents.json` and it keeps naming the dead
/// session.
#[test]
fn pm_ensure_resume_inside_the_pm_worktree_still_tracks_its_launch() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    let mut session = gwt_agent::Session::new(&pm_worktree, "", gwt_agent::AgentId::ClaudeCode);
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.restore_window_on_startup = true;
    session.save(&runtime.sessions_dir).expect("save session");
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture(&session.id, &pm_worktree),
        |_| false,
    )
    .expect("seed stale registration");

    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);

    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .is_empty(),
        "the resume waits for the off-loop worktree preparation"
    );

    let events = drain_pm_worktree_preparation(&mut runtime, &recorded_events);

    assert!(!events.is_empty(), "the prepared resume spawns the PM pane");
    let windows = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .clone();
    assert_eq!(windows.len(), 1, "the resume spawns exactly one PM pane");
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .len(),
        1,
        "the resumed launch must still register the successor session at completion"
    );
}

#[test]
fn pm_bootstrap_ensures_pm_for_open_git_tabs() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    // FR-002: tabs already open at launch get the PM pane from bootstrap.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    runtime.bootstrap();

    // Agent panes never spawn before the canvas reports bounds: bootstrap
    // only queues the ensure (same deferral rule as startup auto-resume).
    assert!(runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .is_empty());
    assert_eq!(runtime.pending_startup_pm_tabs, vec!["tab-1".to_string()]);

    runtime.startup_auto_resume_ready_events();

    let events = drain_pm_worktree_preparation(&mut runtime, &recorded_events);

    assert!(!events.is_empty(), "canvas-ready drain spawns the PM pane");
    let windows = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .clone();
    assert_eq!(windows.len(), 1, "exactly one PM pane spawned");
    assert_eq!(windows[0].preset, WindowPreset::Agent);
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .len(),
        1
    );
    assert!(runtime.pending_startup_pm_tabs.is_empty());
}

#[test]
fn pm_bootstrap_respects_opt_out() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    // FR-002 negative: the project-level opt-out suppresses bootstrap too.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    disable_pm_auto_start(&repo);

    runtime.bootstrap();
    runtime.startup_auto_resume_ready_events();

    assert!(runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .is_empty());
    assert!(runtime
        .project_state(&runtime.test_context())
        .unwrap()
        .pending_pm_launches
        .is_empty());
}

#[test]
fn pm_open_project_skips_migration_pending_repo() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    // A Normal-layout repo opens with migration pending; PM ensure must wait
    // until the migration decision instead of spawning into a layout gwt is
    // about to rewrite.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let project = temp.path().join("project");
    fs::create_dir_all(&project).expect("project dir");
    init_repo(&project);
    let (mut runtime, recorded_events) = sample_runtime_with_events(temp.path(), Vec::new(), None);
    let (blocking_tasks, queued_tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = blocking_tasks;

    runtime.open_project_path_events(project);
    commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);

    let tab_id = runtime.active_tab_id.clone().expect("active tab");
    assert!(runtime
        .tab(&tab_id)
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .iter()
        .all(|window| window.preset != WindowPreset::Agent));
    assert!(runtime
        .project_state(&runtime.test_context())
        .unwrap()
        .pending_pm_launches
        .is_empty());
}

#[test]
fn pm_close_window_deregisters_pm() {
    // FR-013: closing the PM pane is an intentional stop — the registration
    // is cleared and no auto-restart may follow; settings survive.
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
    // Replace the wake-only fixture's known registration with an actual owner
    // launch; its placeholder has no durable PM Session to resume or import.
    gwt::pm_registry::deregister_pm(
        &gwt::pm_registry::pm_prefs_path_for_repo_path(&repo),
        "pm-session-live",
    )
    .expect("retire the known wake-only placeholder registration");
    let _pane = attach_live_pm_pane(&mut runtime, &window_id);
    let (spawner, finalizers) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let pty = owner_runtime_probe(&runtime, &window_id).pty.clone();
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);

    let owner = project_owner_fixture(&mut runtime, &window_id);
    let probe = owner_runtime_probe(&runtime, &window_id);
    let mut candidate = AppRuntime::pm_launch_config(
        &probe.session.as_ref().unwrap().worktree_path,
        &gwt::pm_registry::PmLaunchProfile::default_profile(),
    );
    candidate.command = "must-not-spawn-during-pm-close".into();
    let captured_owner = owner.clone();
    let captured_pty = pty.clone();
    let captured_prefs = prefs_path.clone();
    let candidate_id = owner.pane_id("overlapping-pm");
    let (observed_tx, observed_rx) = std::sync::mpsc::channel();
    let _hook = gwt::project_runtime::agent_frontend::set_owner_agent_dispatch_test_hook(
        probe.grant.as_ref().expect("actual PM grant"),
        gwt::project_runtime::agent_frontend::OwnerAgentDispatchTestStage::BeforeRegistryCleanup,
        move || {
            let child_reaped = captured_pty.try_wait().unwrap().is_some();
            let registration_retained = gwt::pm_registry::load_pm_prefs(&captured_prefs)
                .unwrap()
                .registration
                .is_some();
            let admission = owner_fixture_block_on(captured_owner.command(
                gwt::project_runtime::events::OwnerCommand::LaunchAgent {
                    id: candidate_id.clone(),
                    operation_id: "pm-close-overlap".into(),
                    tab_id: candidate_id.split_once("::").unwrap().0.into(),
                    config: Box::new(candidate),
                    metadata: Box::default(),
                    cols: 80,
                    rows: 24,
                },
            ));
            observed_tx
                .send((child_reaped, registration_retained, admission))
                .unwrap();
        },
    );

    runtime.close_window_events(&window_id);

    let before_finalizer = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load queued prefs");
    assert!(
        before_finalizer.registration.is_some(),
        "durable PM cleanup belongs to the background finalizer"
    );
    assert!(
        pty.try_wait().expect("PM child probe").is_none(),
        "PM cleanup must not run before the captured PTY is reaped"
    );
    let finalizer = finalizers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop()
        .expect("queued PM close finalizer");
    finalizer();

    let (child_reaped, registration_retained, admission) = gwt_core::test_support::recv_event(
        &observed_rx,
        "actual owner PM cleanup reached the registry boundary",
    );
    assert!(
        child_reaped && registration_retained,
        "physical exit precedes registration and worktree mutation"
    );
    assert!(
        admission
            .unwrap_err()
            .contains("canonical PM worktree is still closing"),
        "the same owner protects the PM worktree from an overlapping new child"
    );

    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load finalized prefs");
    assert_eq!(
        prefs.registration, None,
        "closing the PM pane must deregister the PM"
    );
    assert!(
        prefs.settings.auto_start,
        "settings survive deregistration (FR-002)"
    );
    assert!(
        pty.try_wait().expect("PM child reap probe").is_some(),
        "PM worktree cleanup runs only after the old PTY is reaped"
    );
}

#[test]
fn pm_close_completion_stays_with_owner_and_is_dropped_after_owner_closes() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    fs::create_dir_all(&repo_a).expect("repo a");
    fs::create_dir_all(&repo_b).expect("repo b");
    let tabs = vec![
        sample_project_tab("tab-a", "Repo A", repo_a.clone(), ProjectKind::Git, &[]),
        sample_project_tab("tab-b", "Repo B", repo_b.clone(), ProjectKind::Git, &[]),
    ];
    let mut runtime = sample_runtime(temp.path(), tabs, Some("tab-b"));
    let stale_status = BackendEvent::PmStatus {
        project_key: String::new(),
        configured_member_id: None,
        configured_member_name: None,
        running_member_id: None,
        running_session_id: None,
        roster_revision_decimal: None,
        profile_revision: None,
        available: true,
        auto_start: false,
        paused: false,
        loop_interval_secs: 10,
        loop_interval_secs_decimal: "10".to_string(),
        configured_agent_id: "codex".to_string(),
        configured_model: None,
        configured_reasoning: None,
        configured_codex_speed: None,
        configured_fast_mode: None,
        running_agent_id: None,
        running_model: None,
        running_reasoning: None,
        is_running: false,
        is_starting: false,
        agent_options: Vec::new(),
        start_block: None,
    };

    let after_switch = runtime.handle_window_close_finalized(
        "tab-a::pm-a",
        Some(&repo_a),
        Some("pm-a"),
        true,
        true,
        Some(stale_status.clone()),
        super::super::WindowCloseMonitorResult::Noop,
    );
    assert!(
        after_switch
            .iter()
            .all(|outbound| matches!(&outbound.target, DispatchTarget::Project(key) if key == &runtime.project_context("tab-a").expect("owner context").project_key)),
        "a delayed close from repo A must target only repo A"
    );

    runtime.close_project_tab_events("tab-a");
    runtime.close_project_tab_events("tab-b");
    let after_last_tab_close = runtime.handle_window_close_finalized(
        "tab-a::pm-a-final",
        Some(&repo_a),
        Some("pm-a"),
        true,
        false,
        Some(stale_status),
        super::super::WindowCloseMonitorResult::Noop,
    );
    assert!(
        after_last_tab_close
            .iter()
            .all(|outbound| !matches!(outbound.event, BackendEvent::PmStatus { .. })),
        "a delayed close after the last tab closed must not restore stale PM settings"
    );
}

#[test]
fn concurrent_pm_close_completions_keep_counted_fence_and_successor_cache() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .pending_pm_closes
        .insert(repo.clone(), 2);
    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .pm_sessions
        .insert(repo.clone(), "pm-successor".to_string());
    let stale_status = BackendEvent::SchedulerToast {
        host_notice: false,
        notification_transition: None,
        notification_transition_id: None,
        level: "error".to_string(),
        message: "stale predecessor PM status".to_string(),
        issue_number: None,
    };

    let first = runtime.handle_window_close_finalized(
        "tab-1::predecessor-a",
        Some(&repo),
        Some("pm-predecessor-a"),
        true,
        true,
        Some(stale_status),
        super::super::WindowCloseMonitorResult::Noop,
    );
    assert!(first.is_empty(), "a stale PM completion must not broadcast");
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_closes
            .get(&repo),
        Some(&1)
    );
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pm_sessions
            .get(&repo)
            .map(String::as_str),
        Some("pm-successor")
    );

    runtime.handle_window_close_finalized(
        "tab-1::predecessor-b",
        Some(&repo),
        Some("pm-predecessor-b"),
        true,
        false,
        None,
        super::super::WindowCloseMonitorResult::Noop,
    );
    assert!(!runtime
        .project_state(&runtime.test_context())
        .unwrap()
        .pending_pm_closes
        .contains_key(&repo));
}

#[test]
fn non_pm_pane_close_does_not_count_the_pm_close_fence() {
    // PR #3787 review: `pending_pm_closes` fences `ensure_pm_agent_events`
    // (Automatic / Explicit triggers) and thereby PM crash respawn. Closing
    // an ordinary agent pane in the same project must not raise that fence —
    // only a close of the registered PM session may.
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, finalizers) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let window_id = "tab-1::agent-1".to_string();
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "worker-session-live".to_string();
    runtime
        .active_agent_sessions
        .insert(window_id.clone(), session);
    insert_test_pane_runtime(&mut runtime, &window_id);
    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .pm_sessions
        .insert(repo.clone(), "pm-session-live".to_string());

    runtime.close_window_events(&window_id);

    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_closes
            .is_empty(),
        "a non-PM pane close must not fence PM ensure"
    );
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pm_sessions
            .get(&repo)
            .map(String::as_str),
        Some("pm-session-live"),
        "the registered PM session survives a worker pane close"
    );
    let finalizer = finalizers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop()
        .expect("queued close finalizer");
    finalizer();
}

#[test]
fn pm_pane_close_counts_the_pm_close_fence() {
    // PR #3787 review companion: the fence still counts an explicit close of
    // the registered PM session itself, and the finalized completion releases
    // exactly that count.
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, finalizers) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let window_id = "tab-1::agent-1".to_string();
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "pm-session-live".to_string();
    runtime
        .active_agent_sessions
        .insert(window_id.clone(), session);
    insert_test_pane_runtime(&mut runtime, &window_id);
    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .pm_sessions
        .insert(repo.clone(), "pm-session-live".to_string());

    runtime.close_window_events(&window_id);

    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_closes
            .get(&repo),
        Some(&1),
        "closing the registered PM session raises the ensure fence"
    );
    assert!(
        !runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pm_sessions
            .contains_key(&repo),
        "the closing PM session leaves the in-memory registration cache"
    );
    let finalizer = finalizers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop()
        .expect("queued PM close finalizer");
    finalizer();
    runtime.handle_window_close_finalized(
        &window_id,
        Some(&repo),
        Some("pm-session-live"),
        true,
        false,
        None,
        super::super::WindowCloseMonitorResult::Noop,
    );
    assert!(
        !runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_closes
            .contains_key(&repo),
        "the finalized PM close releases the fence"
    );
}

#[test]
fn pm_crash_records_backoff_and_respawns() {
    // FR-003/AS5: an unexpected exit keeps the registration, records the
    // crash on the backoff ladder, and (first crash) respawns immediately by
    // resuming the same conversation.
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let repo = repo.canonicalize().unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1".to_string();
    let _pane = attach_live_pm_pane(&mut runtime, &window_id);
    let probe = owner_runtime_probe(&runtime, &window_id);
    let session_id = probe.session.as_ref().unwrap().id.clone();
    let source_restore =
        gwt_agent::Session::load(&runtime.sessions_dir.join(format!("{session_id}.toml")))
            .unwrap()
            .restore_window_on_startup;
    let owner = project_owner_fixture(&mut runtime, &window_id);
    let mut source = owner.subscribe();
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).unwrap();
    runtime.sync_pm_session_cache(&repo, prefs.registration.as_ref());
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    probe
        .pty
        .kill()
        .expect("terminate the actual PM child unexpectedly");
    let lifecycle_events = owner_fixture_block_on(async {
        let mut events = Vec::new();
        // test-hygiene: allow-wall-clock-deadline actual child exit and owner lifecycle response hang guard
        let completed = tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let event = source.recv().await.expect("actual owner lifecycle");
                let done = matches!(&event, gwt::project_runtime::events::OwnerEvent::PmLifecycle { outcome, .. } if outcome.session_id == session_id);
                events.push(event);
                if done { break; }
            }
        }).await;
        if completed.is_err() {
            let statuses: Vec<_> = events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        gwt::project_runtime::events::OwnerEvent::Status { .. }
                            | gwt::project_runtime::events::OwnerEvent::Closed { .. }
                            | gwt::project_runtime::events::OwnerEvent::PmLifecycle { .. }
                    )
                })
                .collect();
            let current = owner.probe(&probe.id, probe.incarnation).await;
            let current = current.as_ref().map(|probe| {
                (
                    probe.status,
                    &probe.detail,
                    probe.policy.recoverable_error,
                    probe.policy.quota_hold.is_some(),
                    probe.pty.try_wait(),
                )
            });
            panic!("owner PM crash did not settle: events={statuses:?}; current={current:?}; prefs={:?}",
                gwt::pm_registry::load_pm_prefs(&prefs_path));
        }
        events
    });
    assert!(
        probe.pty.try_wait().unwrap().is_some(),
        "crash mutation follows actual reap"
    );
    let context = runtime.test_context();
    let identity = owner.client().identity().unwrap().clone();
    for event in lifecycle_events {
        runtime.handle_project_owner_event(&context, 1, &identity, event);
    }
    assert!(
        !runtime.active_agent_sessions.contains_key(&window_id),
        "successful physical PM cleanup releases its reservation before Closed arrives"
    );
    assert!(
        runtime
            .project_state(&context)
            .unwrap()
            .pending_pm_worktree_preparations
            .contains(&repo),
        "the canonical crash result requests the existing resume preparation"
    );
    drain_queued_blocking_tasks(&tasks);
    assert_eq!(
        recorded
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(
                recorded_project_payload(event),
                UserEvent::PmWorktreePrepared { .. }
            ))
            .count(),
        1,
        "the exact PM crash requests one preparation alongside census work"
    );
    drain_pm_worktree_preparation(&mut runtime, &recorded);
    assert_eq!(
        gwt_agent::Session::load(&runtime.sessions_dir.join(format!("{session_id}.toml")))
            .unwrap()
            .restore_window_on_startup,
        source_restore,
        "a PM crash preserves the saved automatic resume decision"
    );

    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load prefs");
    let registration = prefs
        .registration
        .expect("crash must keep the registration");
    assert_eq!(
        registration.consecutive_crashes, 1,
        "crash is recorded on the backoff ladder"
    );
    assert_eq!(
        runtime.pending_launch_completions.len(),
        1,
        "immediate respawn resumes the PM conversation"
    );
    assert_eq!(
        runtime.pending_auto_resume_sources.get(&window_id),
        Some(&session_id),
        "the single owner restore intent resumes the original PM Session"
    );
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .len(),
        1,
        "the resumed PM is tracked even when its saved alias is reused"
    );
}

#[test]
fn pm_crash_with_unreadable_registration_preserves_durable_state() {
    use gwt::project_runtime::events::{OwnerCommand, OwnerEvent};

    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let repo = repo.canonicalize().unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1";
    let pane = attach_live_pm_pane(&mut runtime, window_id);
    let probe = owner_runtime_probe(&runtime, window_id);
    let session_id = probe.session.as_ref().unwrap().id.clone();
    let owner = project_owner_fixture(&mut runtime, window_id);
    let mut source = owner.subscribe();
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let original = fs::read(&prefs_path).expect("actual PM registration bytes");
    let unreadable = b"{unreadable PM registration\n";
    fs::write(&prefs_path, unreadable).expect("make only the PM registration unreadable");
    let registration_unreadable = gwt::pm_registry::load_pm_prefs(&prefs_path).is_err();
    let killed = probe.pty.kill();
    let (exited, health, retained, events) = owner_fixture_block_on(async {
        let mut events = Vec::new();
        // test-hygiene: allow-wall-clock-deadline actual child exit and exact owner status hang guard; no elapsed-time assertion establishes ownership
        let exited = tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let event = source.recv().await.map_err(|error| error.to_string())?;
                let done = matches!(&event, OwnerEvent::Status {
                    id, incarnation, status: WindowProcessStatus::Error, exit_confirmed: true, ..
                } if id == &probe.id && *incarnation == probe.incarnation);
                events.push(event);
                if done {
                    return Ok::<(), String>(());
                }
            }
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
        let health = owner.command(OwnerCommand::Health).await;
        while let Ok(event) = source.try_recv() {
            events.push(event);
        }
        let retained = owner.probe(&probe.id, probe.incarnation).await;
        (exited, health, retained, events)
    });
    let unknown_after = fs::read(&prefs_path);
    let lifecycle_seen = events
        .iter()
        .any(|event| matches!(event, OwnerEvent::PmLifecycle { .. }));
    let same_identity = retained.as_ref().is_ok_and(|retained| {
        retained.id == probe.id
            && retained.incarnation == probe.incarnation
            && Arc::ptr_eq(&retained.pty, &probe.pty)
            && retained.pty.process_id() == probe.pty.process_id()
            && retained.session.as_ref().map(|session| &session.id) == Some(&session_id)
    });
    let retained_error = retained
        .as_ref()
        .is_ok_and(|retained| retained.status == WindowProcessStatus::Error);
    let exited_child = probe.pty.try_wait();

    // Restore the fault before the exact close, even on a RED run. Session
    // exit receipts may legitimately advance; only the unreadable PM state
    // and its lifecycle mutation were refused.
    fs::write(&prefs_path, original).expect("restore the actual PM registration before cleanup");
    let closed = owner_fixture_block_on(owner.command(OwnerCommand::Close {
        id: probe.id.clone(),
        incarnation: probe.incarnation,
    }));
    let reaped = probe.pty.tree_exit_confirmed();
    drop(pane);
    runtime.test_project_owners.remove(&repo);
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("fixture's sole owner")
            .shutdown(),
    );

    assert!(registration_unreadable);
    assert!(killed.is_ok(), "actual child termination: {killed:?}");
    assert!(
        exited.is_ok(),
        "actual exact-incarnation error status: {exited:?}"
    );
    assert!(health.is_ok(), "the owner mailbox remains available");
    assert!(exited_child.is_ok_and(|exit| exit.is_some()));
    assert!(
        !lifecycle_seen,
        "unknown registration cannot count a PM crash or request respawn"
    );
    assert_eq!(unknown_after.unwrap(), unreadable);
    assert!(
        same_identity && retained_error,
        "the exact physical diagnostic remains owned until explicit cleanup"
    );
    assert!(
        closed.is_ok(),
        "exact cleanup after registration restoration: {closed:?}"
    );
    assert!(reaped);
}

#[test]
fn pm_close_reaps_clean_and_migrated_legacy_scratch_but_keeps_unknown_files() {
    // T-016/T249a: known legacy PM notes are migrated out of the disposable
    // worktree before reaping. Unknown files remain fail-closed user work.
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);

    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    fs::write(pm_worktree.join("user-file.txt"), "user work").expect("write unknown user file");
    close_registered_pm_worktree_fixture(temp.path(), &repo, &pm_worktree, "unknown");
    assert!(
        pm_worktree.exists(),
        "an unknown user-authored file must keep the PM worktree"
    );
    assert_eq!(
        fs::read_to_string(pm_worktree.join("user-file.txt")).expect("read unknown user file"),
        "user work"
    );

    fs::remove_file(pm_worktree.join("user-file.txt")).expect("remove unknown user file");
    close_registered_pm_worktree_fixture(temp.path(), &repo, &pm_worktree, "clean");
    assert!(
        !pm_worktree.exists(),
        "a clean PM worktree is reaped when the PM deregisters"
    );

    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    let legacy_notes = b"legacy PM notes survive close";
    fs::write(pm_worktree.join("pm-notes.md"), legacy_notes).expect("write legacy PM notes");
    close_registered_pm_worktree_fixture(temp.path(), &repo, &pm_worktree, "legacy");
    assert!(
        !pm_worktree.exists(),
        "known legacy PM scratch is migrated and no longer keeps the worktree"
    );
    let scratch = gwt::pm_registry::pm_scratch_dir_for_repo_path(&repo);
    assert_eq!(
        fs::read(scratch.join("pm-notes.md")).expect("read migrated PM notes"),
        legacy_notes,
        "legacy PM notes must be preserved byte-for-byte in project-state scratch"
    );

    let seed = temp.path().join("seed");
    fs::create_dir_all(seed.join("tasks")).expect("seed tracked tasks");
    fs::write(seed.join("tasks/todo.md"), "tracked project task\n").expect("tracked task");
    run_git(&seed, &["add", "tasks/todo.md"]);
    run_git(&seed, &["commit", "-qm", "add tracked project task"]);
    run_git(
        &seed,
        &[
            "push",
            temp.path()
                .join("origin.git")
                .to_str()
                .expect("origin path"),
            "develop",
        ],
    );
    run_git(&repo, &["fetch", "origin", "develop"]);
    run_git(&repo, &["reset", "--hard", "origin/develop"]);
    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    let modified_tracked_notes = b"PM-local tracked task update\n";
    fs::write(pm_worktree.join("tasks/todo.md"), modified_tracked_notes)
        .expect("modify tracked legacy notes");
    close_registered_pm_worktree_fixture(temp.path(), &repo, &pm_worktree, "tracked-legacy");
    assert!(
        !pm_worktree.exists(),
        "durably externalized tracked legacy notes must not leave a synthetic deletion that blocks cleanup"
    );
    assert_eq!(
        fs::read(scratch.join("tasks/todo.md")).expect("externalized tracked PM notes"),
        modified_tracked_notes
    );
}

#[test]
fn pm_close_records_scratch_migration_failure_and_preserves_files() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    let legacy = pm_worktree.join("pm-notes.md");
    let legacy_bytes = b"legacy source remains";
    fs::write(&legacy, legacy_bytes).expect("write legacy PM notes");
    let scratch = gwt::pm_registry::pm_scratch_dir_for_repo_path(&repo);
    fs::create_dir_all(&scratch).expect("create PM scratch root");
    let destination = scratch.join("pm-notes.md");
    let destination_bytes = b"existing destination remains";
    fs::write(&destination, destination_bytes).expect("seed destination collision");

    close_registered_pm_worktree_fixture(temp.path(), &repo, &pm_worktree, "migration-failure");

    assert!(
        pm_worktree.exists(),
        "migration failure must keep the PM worktree"
    );
    assert_eq!(fs::read(&legacy).expect("read legacy source"), legacy_bytes);
    assert_eq!(
        fs::read(&destination).expect("read colliding destination"),
        destination_bytes
    );
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load PM prefs");
    let freshness = prefs
        .worktree_freshness
        .expect("scratch migration failure must be durably visible");
    assert!(matches!(
        freshness.state,
        gwt::pm_registry::PmWorktreeFreshnessState::Stale
            | gwt::pm_registry::PmWorktreeFreshnessState::Unknown
    ));
    assert_eq!(
        freshness.failure_stage,
        Some(gwt::pm_registry::PmWorktreeRefreshFailureStage::ScratchMigration)
    );
    assert!(matches!(
        freshness.target_observation,
        gwt::pm_registry::PmWorktreeTargetObservation::Cached
            | gwt::pm_registry::PmWorktreeTargetObservation::Unavailable
    ));
    let reason = freshness
        .failure_reason
        .expect("migration failure must include a reason");
    let destination_text = destination.to_string_lossy();
    assert!(
        reason.contains(destination_text.as_ref()),
        "failure reason must identify the colliding destination: {reason}"
    );
}

#[test]
fn pm_close_reaps_worktree_with_only_generated_hook_config() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    gwt_skills::generate_codex_hooks_for_mode(
        &pm_worktree,
        gwt_skills::CodexHookDiscoveryMode::WorktreeLocal,
    )
    .expect("generate managed Codex hooks");
    let hooks = pm_worktree.join(".codex/hooks.json");
    assert!(hooks.exists(), "managed hook fixture must exist");
    assert!(
        !gwt_skills::managed_hook_config_has_user_content(&hooks),
        "freshly generated hooks must contain only disposable gwt content"
    );

    close_registered_pm_worktree_fixture(temp.path(), &repo, &pm_worktree, "generated-hooks");

    assert!(
        !pm_worktree.exists(),
        "pure gwt-generated hook config must not keep the PM worktree"
    );
}

#[test]
fn pm_close_keeps_generated_hook_config_with_user_content() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    gwt_skills::generate_codex_hooks_for_mode(
        &pm_worktree,
        gwt_skills::CodexHookDiscoveryMode::WorktreeLocal,
    )
    .expect("generate managed Codex hooks");
    let hooks = pm_worktree.join(".codex/hooks.json");
    let mut rendered: serde_json::Value =
        serde_json::from_slice(&fs::read(&hooks).expect("read managed hooks"))
            .expect("parse managed hooks");
    rendered
        .as_object_mut()
        .expect("managed hooks object")
        .insert("user-setting".to_string(), serde_json::json!(true));
    fs::write(
        &hooks,
        serde_json::to_vec_pretty(&rendered).expect("render user-extended hooks"),
    )
    .expect("write user-extended hooks");
    assert!(
        gwt_skills::managed_hook_config_has_user_content(&hooks),
        "the added key must classify the merged config as user content"
    );

    close_registered_pm_worktree_fixture(temp.path(), &repo, &pm_worktree, "user-hooks");

    assert!(
        pm_worktree.exists(),
        "user content in a merged hook config must keep the PM worktree"
    );
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(&hooks).expect("read retained user hooks"))
            .expect("parse retained user hooks");
    assert_eq!(
        persisted.get("user-setting"),
        Some(&serde_json::json!(true))
    );
}

#[test]
fn workspace_view_marks_only_the_registered_pm_window() {
    // SPEC-3431 FR-020: the frontend needs to tell the PM window apart from
    // ordinary agent windows, and the marker must follow the durable
    // registration — never a stale persisted flag.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);

    let mut persisted = empty_workspace_state();
    let mut pm_window = sample_window("agent-1", WindowPreset::Agent, WindowProcessStatus::Running);
    pm_window.session_id = Some("pm-session".to_string());
    let mut other_window =
        sample_window("agent-2", WindowPreset::Agent, WindowProcessStatus::Running);
    other_window.session_id = Some("worker-session".to_string());
    persisted.windows = vec![pm_window, other_window];

    let tab = ProjectTabRuntime {
        id: "tab-1".to_string(),
        title: "Repo".to_string(),
        project_root: repo.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(persisted),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let foreign_repo = temp.path().join("foreign-repo");
    fs::create_dir_all(&foreign_repo).expect("foreign repo");
    init_repo(&foreign_repo);
    let foreign_tab = sample_project_tab(
        "tab-foreign",
        "Foreign",
        foreign_repo,
        ProjectKind::Git,
        &[],
    );
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab, foreign_tab], Some("tab-1"));

    let before = runtime.workspace_view_for_tab(runtime.tab("tab-1").expect("tab"));
    assert!(
        before.windows.iter().all(|window| !window.is_pm),
        "no registration means no PM window"
    );

    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .pm_sessions
        .insert(repo.clone(), "pm-session".to_string());

    let view = runtime.workspace_view_for_tab(runtime.tab("tab-1").expect("tab"));
    let marked: Vec<&str> = view
        .windows
        .iter()
        .filter(|window| window.is_pm)
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(
        marked,
        vec!["tab-1::agent-1"],
        "exactly the registered PM session's window is marked"
    );

    // Chat projection must use the same registration as the role marker.
    // A worker's transcript is never exposed through the PM endpoint.
    for (id, availability) in [
        ("tab-1::agent-1", "waiting"),
        ("tab-1::agent-2", "unsupported"),
    ] {
        let request = serde_json::from_value(serde_json::json!({
            "kind": "load_pm_conversation", "id": id
        }))
        .expect("PM conversation request");
        let replies = runtime.handle_frontend_event("chat-client".to_string(), request);
        assert_eq!(replies.len(), 1);
        let reply = serde_json::to_value(&replies[0].event).unwrap();
        assert_eq!(reply["kind"], "pm_conversation");
        assert_eq!(reply["snapshot"]["availability"], availability);
        assert_eq!(reply["snapshot"]["messages"], serde_json::json!([]));
    }

    let foreign_context = runtime
        .project_context("tab-foreign")
        .expect("foreign context");
    assert!(
        runtime
            .handle_frontend_event_for_project(
                &foreign_context,
                "foreign-client".to_owned(),
                FrontendEvent::LoadPmConversation {
                    id: "tab-1::agent-1".to_owned()
                },
            )
            .is_empty(),
        "a project-scoped client cannot request another project's PM"
    );

    let native_home = temp.path().join("claude-home");
    let _claude_home = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &native_home);
    let native_dir = native_home.join("projects/project");
    fs::create_dir_all(&native_dir).expect("native transcript directory");
    fs::write(
        native_dir.join("native-pm.jsonl"),
        format!(
            "{}\n{}\n",
            serde_json::json!({
                "type":"assistant", "uuid":"working", "sessionId":"native-pm", "cwd":repo,
                "message":{"role":"assistant","stop_reason":"tool_use",
                    "content":[{"type":"text","text":"I look at it"}]}
            }),
            serde_json::json!({
                "type":"assistant", "uuid":"answer", "sessionId":"native-pm", "cwd":repo,
                "message":{"role":"assistant","content":[{"type":"text","text":"PM answer"}]}
            })
        ),
    )
    .expect("native transcript");
    let mut session = gwt_agent::Session::new(&repo, "pm", gwt_agent::AgentId::ClaudeCode);
    session.id = "pm-session".to_owned();
    session.agent_session_id = Some("native-pm".to_owned());
    session.save(&runtime.sessions_dir).expect("PM session");
    assert!(
        runtime
            .handle_frontend_event(
                "chat-client".to_owned(),
                FrontendEvent::LoadPmConversation {
                    id: "tab-1::agent-1".to_owned()
                },
            )
            .is_empty(),
        "native reads return asynchronously"
    );
    wait_for_recorded_event("PM conversation read", &recorded_events, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::PmConversationLoaded { .. }
            )
        })
    });
    let completion = recorded_events
        .lock()
        .unwrap()
        .iter()
        .find(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::PmConversationLoaded { .. }
            )
        })
        .unwrap()
        .clone();
    let UserEvent::PmConversationLoaded {
        client_id,
        window_id,
        session_id,
        snapshot,
    } = runtime
        .accept_project_completion(completion)
        .expect("current project completion")
    else {
        panic!("expected PM conversation completion");
    };
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.messages[0].text, "PM answer");
    let replies = runtime.pm_conversation_loaded_events(
        client_id.clone(),
        &window_id,
        &session_id,
        snapshot.clone(),
    );
    assert!(
        matches!(replies.as_slice(), [OutboundEvent { target: DispatchTarget::Client(id), event: BackendEvent::PmConversation { .. }, .. }] if id == "chat-client")
    );

    // A native /clear may rotate the conversation without replacing the gwt
    // Session. A queued old read must not overwrite that new conversation.
    session.agent_session_id = Some("native-successor".to_owned());
    session
        .save(&runtime.sessions_dir)
        .expect("rotated native conversation");
    assert!(runtime
        .pm_conversation_loaded_events(client_id.clone(), &window_id, &session_id, snapshot.clone())
        .is_empty());
    session.agent_session_id = Some("native-pm".to_owned());
    session
        .save(&runtime.sessions_dir)
        .expect("original native identity");
    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .pm_sessions
        .insert(repo, "restarted-pm-session".to_owned());
    assert!(runtime
        .pm_conversation_loaded_events(client_id, &window_id, &session_id, snapshot)
        .is_empty());
}

/// SPEC #3885 T-020 (Issue #4082 AC-1): the workspace view carries the moment
/// the agent's PTY runtime started, so the Issue row's elapsed time survives a
/// frontend reload instead of restarting from the last observed state change.
/// The field is wire-only: the persisted image never learns it.
#[test]
fn workspace_view_carries_the_runtime_start_time_for_live_agent_windows() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);

    let mut persisted = empty_workspace_state();
    persisted.windows = vec![
        sample_window("agent-1", WindowPreset::Agent, WindowProcessStatus::Running),
        sample_window("agent-2", WindowPreset::Agent, WindowProcessStatus::Running),
    ];
    let tab = ProjectTabRuntime {
        id: "tab-1".to_string(),
        title: "Repo".to_string(),
        project_root: repo.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(persisted),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let before_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64;
    insert_test_pane_runtime(&mut runtime, "tab-1::agent-1");
    let after_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64;

    let view = runtime.workspace_view_for_tab(runtime.tab("tab-1").expect("tab"));
    let live = view
        .windows
        .iter()
        .find(|window| window.id == "tab-1::agent-1")
        .expect("live agent window");
    let started = live
        .runtime_started_at_ms
        .expect("a window with a live PTY runtime reports when it started");
    assert!(
        (before_ms..=after_ms).contains(&started),
        "start time {started} must fall inside the install window {before_ms}..={after_ms}"
    );
    let idle = view
        .windows
        .iter()
        .find(|window| window.id == "tab-1::agent-2")
        .expect("agent window without a runtime");
    assert_eq!(
        idle.runtime_started_at_ms, None,
        "no PTY runtime means no start time"
    );
    assert!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .iter()
            .all(|window| window.runtime_started_at_ms.is_none()),
        "the start time is wire-only and never enters the persisted image"
    );
    // The wire field must not be readable back from disk either.
    let json = serde_json::json!({
        "id": "agent-9",
        "title": "Agent",
        "preset": "agent",
        "geometry": { "x": 0, "y": 0, "width": 100, "height": 100 },
        "z_index": 1,
        "status": "running",
        "runtime_started_at_ms": 1_700_000_000_000u64,
    });
    let restored: gwt::PersistedWindowState =
        serde_json::from_value(json).expect("window state deserializes");
    assert_eq!(restored.runtime_started_at_ms, None);

    runtime.stop_window_runtime("tab-1::agent-1");
}

#[test]
fn open_pm_agent_event_routes_to_the_active_tab_ensure() {
    // SPEC-3431 FR-018/FR-019: the launcher event must reach the ensure gate
    // for the ACTIVE tab and carry the caller's canvas bounds so an existing
    // PM gets framed rather than merely raised.
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    runtime.handle_frontend_event("client-1".to_string(), FrontendEvent::OpenPmAgent {});

    let events = drain_pm_worktree_preparation(&mut runtime, &recorded_events);

    assert!(!events.is_empty(), "the launcher must produce events");
    let windows = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .clone();
    assert_eq!(windows.len(), 1, "the launcher started the PM pane");
    assert_eq!(windows[0].preset, WindowPreset::Agent);
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .len(),
        1
    );
}

/// SPEC-3431 FR-026: the auto-start opt-out governs the NEXT project open, not
/// the session that is running right now. Stopping the live PM as a side
/// effect of unticking a checkbox would destroy a conversation the user never
/// asked to end.
#[test]
fn set_pm_auto_start_and_pause_resume_preserve_live_pm_and_monitor() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1".to_string();
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "pm-session-live".to_string();
    runtime
        .active_agent_sessions
        .insert(window_id.clone(), session);
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &repo),
        |_| false,
    )
    .expect("seed registration");

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetPmAutoStart { enabled: false },
    );

    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load prefs");
    assert!(!prefs.settings.auto_start, "the opt-out must persist");
    assert!(
        prefs.registration.is_some(),
        "the live PM keeps its registration"
    );
    assert!(
        runtime.live_pm_window_id("pm-session-live").is_some(),
        "the live PM pane must keep running"
    );
    assert!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .iter()
            .any(|window| window.id == "agent-1"),
        "the PM window must not be closed by a settings write"
    );

    // The panel is driven by pm_status; a write that does not broadcast leaves
    // the UI showing the old value until some unrelated event arrives.
    let status = events
        .iter()
        .find_map(|outbound| match &outbound.event {
            BackendEvent::PmStatus {
                auto_start,
                is_running,
                ..
            } => Some((*auto_start, *is_running)),
            _ => None,
        })
        .expect("the settings write must broadcast pm_status");
    assert_eq!(status, (false, true), "status mirrors prefs + live pane");

    let monitor_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&monitor_path, &gwt::SchedulerPrefs::default())
        .expect("seed independent Monitor prefs");
    let monitor_before = fs::read(&monitor_path).expect("read Monitor prefs");
    let mut resumed_bytes = None;
    for paused in [true, false, false] {
        let events = runtime.handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SetPmPaused { paused },
        );
        let current = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("reload PM prefs");
        let mut expected = prefs.clone();
        expected.settings.paused = paused;
        assert_eq!(current, expected, "only the pause setting changes");
        assert_eq!(
            fs::read(&monitor_path).expect("read Monitor prefs"),
            monitor_before
        );
        assert_eq!(
            runtime.live_pm_window_id("pm-session-live").as_deref(),
            Some(window_id.as_str())
        );
        assert!(
            runtime
                .project_state(&runtime.test_context())
                .expect("project state")
                .pending_pm_launches
                .is_empty(),
            "pause/resume must not launch a successor"
        );
        assert!(
            events.iter().any(|outbound| matches!(
                (&outbound.target, &outbound.event),
                (DispatchTarget::Project(key), BackendEvent::PmStatus {
                    paused: actual, is_running: true, ..
                }) if Some(key) == runtime.project_key_for_tab("tab-1") && *actual == paused
            )),
            "every committed pause/resume must broadcast its state to the project"
        );
        if !paused {
            let bytes = (
                fs::read(&prefs_path).expect("read resumed PM prefs"),
                fs::read(gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo))
                    .expect("read resumed loop state"),
            );
            if let Some(previous) = &resumed_bytes {
                assert_eq!(
                    &bytes, previous,
                    "repeated Resume must not re-arm the loop again"
                );
            }
            resumed_bytes = Some(bytes);
        }
    }
}

#[test]
fn set_pm_loop_interval_rejects_below_floor_without_mutation_or_status() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1".to_string();
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "pm-session-live".to_string();
    runtime.active_agent_sessions.insert(window_id, session);
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &repo),
        |_| false,
    )
    .expect("seed registration");
    let before = fs::read(&prefs_path).expect("read seeded prefs");

    for rejected in [0, 9] {
        let events = runtime.handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SetPmLoopInterval {
                loop_interval_secs: rejected,
            },
        );

        assert_eq!(
            fs::read(&prefs_path).expect("read rejected prefs"),
            before,
            "a rejected backend value must leave agents.json byte-identical"
        );
        assert!(
            events
                .iter()
                .all(|outbound| !matches!(outbound.event, BackendEvent::PmStatus { .. })),
            "a rejected write must not broadcast a misleading committed status"
        );
    }
    assert!(
        runtime.live_pm_window_id("pm-session-live").is_some(),
        "rejection must not touch the live PM pane"
    );
}

#[test]
fn set_pm_loop_interval_accepts_minimum_and_preserves_live_pm() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1".to_string();
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "pm-session-live".to_string();
    runtime
        .active_agent_sessions
        .insert(window_id.clone(), session);
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &repo),
        |_| false,
    )
    .expect("seed registration");
    gwt::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        prefs.settings.auto_start = false;
        prefs.settings.launch_profile = Some(gwt::pm_registry::PmLaunchProfile {
            codex_speed: None,
            fast_mode: None,
            agent_id: "codex".to_string(),
            model: Some("gpt-5.1-codex-max".to_string()),
            reasoning: Some("high".to_string()),
            version: None,
        });
    })
    .expect("seed non-target PM prefs");
    let prefs_before = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load seeded prefs");
    let windows_before = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .iter()
        .map(|window| window.id.clone())
        .collect::<Vec<_>>();

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetPmLoopInterval {
            loop_interval_secs: 10,
        },
    );

    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("reload committed prefs");
    assert_eq!(prefs.settings.loop_interval_secs, 10);
    let mut expected_prefs = prefs_before;
    expected_prefs.settings.loop_interval_secs = 10;
    assert_eq!(
        prefs, expected_prefs,
        "the interval mutation must preserve auto-start, profile, and registration"
    );
    let status = events
        .iter()
        .find_map(|outbound| match (&outbound.target, &outbound.event) {
            (
                DispatchTarget::Project(key),
                BackendEvent::PmStatus {
                    loop_interval_secs,
                    is_running,
                    ..
                },
            ) if Some(key) == runtime.project_key_for_tab("tab-1") => {
                Some((*loop_interval_secs, *is_running))
            }
            _ => None,
        })
        .expect("a committed write must broadcast pm_status");
    assert_eq!(status, (10, true));
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .is_empty(),
        "write must not restart PM"
    );
    assert_eq!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .iter()
            .map(|window| window.id.clone())
            .collect::<Vec<_>>(),
        windows_before,
        "write must keep the live pane unchanged"
    );
    assert_eq!(
        runtime
            .active_agent_sessions
            .get(&window_id)
            .map(|session| session.session_id.as_str()),
        Some("pm-session-live")
    );
    let state_files = fs::read_dir(prefs_path.parent().expect("project-state dir"))
        .expect("read project-state")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    // The open Project fixture also persists its observation and advisory lock.
    assert!(
        state_files.iter().all(|name| matches!(
            name.as_str(),
            "agents.json"
                | "agents.lock"
                | "pm.lock"
                | "project-window-runtime.json"
                | "project-window-runtime.lock"
        )),
        "the shared durable prefs writer must clean up scratch files: {state_files:?}"
    );
}

/// SPEC-3431 FR-026: only agents with a `gwt-pm` skills mirror can resolve the
/// `$gwt-pm` bootstrap prompt. Persisting an unsupported one would hand the PM
/// a prompt that resolves to nothing, so the write is refused outright rather
/// than silently falling back at launch time.
#[test]
fn set_pm_launch_profile_rejects_an_unsupported_agent() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(&worktree).unwrap();
    let selected_member = gwt::agent_registry::reserve_new_pm_member(
        &repo,
        &runtime.sessions_dir,
        &worktree,
        "profile-test-reservation",
    )
    .unwrap()
    .member
    .agent_member_id;

    let window_id = "tab-1::agent-1".to_string();
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "pm-session-live".to_string();
    runtime
        .active_agent_sessions
        .insert(window_id.clone(), session);
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &repo),
        |_| false,
    )
    .expect("seed registration");

    runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetPmLaunchProfile {
            project_key: Some(gwt_core::paths::project_scope_hash(&repo).to_string()),
            member_id: Some(selected_member.clone()),
            request_id: Some("profile-fixture".into()),
            expected_profile_revision: Some(gwt::pm_registry::pm_profile_revision(
                &gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(
                    &repo,
                ))
                .unwrap(),
            )),
            codex_speed: None,
            fast_mode: None,
            agent_id: "gemini".to_string(),
            model: Some("gemini-3-pro".to_string()),
            reasoning: None,
        },
    );

    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load prefs");
    assert_eq!(
        prefs.settings.launch_profile, None,
        "an agent without a gwt-pm mirror must never be persisted"
    );

    runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetPmLaunchProfile {
            project_key: Some(gwt_core::paths::project_scope_hash(&repo).to_string()),
            member_id: Some(selected_member.clone()),
            request_id: Some("profile-fixture".into()),
            expected_profile_revision: Some(gwt::pm_registry::pm_profile_revision(
                &gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(
                    &repo,
                ))
                .unwrap(),
            )),
            codex_speed: None,
            fast_mode: None,
            agent_id: "codex".to_string(),
            model: Some("gpt-5.1-codex-max".to_string()),
            reasoning: Some("high".to_string()),
        },
    );

    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).expect("load prefs");
    let profile = prefs
        .settings
        .launch_profile
        .expect("a supported agent is persisted");
    assert_eq!(profile.agent_id, "codex");
    assert_eq!(profile.model.as_deref(), Some("gpt-5.1-codex-max"));
    assert_eq!(profile.reasoning.as_deref(), Some("high"));
    // A profile change is not a stop: the running conversation continues until
    // the user explicitly restarts.
    assert!(
        runtime.live_pm_window_id("pm-session-live").is_some(),
        "changing the profile must not touch the running pane"
    );
}

/// SPEC-3431 FR-026: a restart swaps the agent, so it must end the old pane and
/// bring a new one up — but the PM worktree holds the PM's own notes, and an
/// intentional close reaps a clean one. The restart path must keep it.
/// Issue #7542: a failed PM launch is reported as "the PM is not running"
/// with a recovery the operator can run, not only as an Agent launch error.
#[test]
fn a_failed_pm_launch_is_reported_as_a_restartable_pm_start_block() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").expect("project context");

    assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", "the launch was refused"));

    let BackendEvent::PmStatus {
        is_running,
        start_block,
        ..
    } = runtime.pm_status_event(&context)
    else {
        panic!("expected a pm_status event");
    };
    assert!(!is_running);
    let block = start_block.expect("the failed launch is surfaced as a start block");
    assert_eq!(block.kind, gwt::pm_registry::PmStartBlockKind::LaunchFailed);
    assert!(block.restart_clears_it);
    assert_eq!(block.reason, "the launch was refused");
    assert!(block.required_operation.contains("Restart Project Manager"));
}

/// Issue #7664: right after an update the machine Agent capacity observation
/// is briefly unavailable. A PM launch refused for that reason must be retried
/// on the scheduled tick instead of leaving the project without a PM; a
/// non-transient refusal keeps waiting for the operator.
#[test]
fn a_transient_capacity_refusal_retries_the_pm_on_the_scheduled_tick() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let context = runtime.project_context("tab-1").expect("project context");

    assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", "the launch was refused"));
    runtime.retry_transient_pm_launch_failures();
    assert!(
        runtime.pending_startup_pm_tabs.is_empty(),
        "a non-transient refusal is not retried automatically"
    );

    for detail in [
        "Machine Agent capacity observation is unavailable; wait for the next fresh measurement",
        "Machine Agent census is uncertain; wait for its next observation",
    ] {
        runtime.pending_startup_pm_tabs.clear();
        assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", detail));
        assert!(
            runtime.pending_startup_pm_tabs.is_empty(),
            "the retry waits for the scheduled tick"
        );
        runtime.retry_transient_pm_launch_failures();
        assert_eq!(runtime.pending_startup_pm_tabs, vec!["tab-1".to_string()]);
    }

    // What a crash left behind ends by itself. The first look comes at once,
    // the later ones less often.
    let left = "Registered PM conversation retains live or unknown runtime evidence";
    let taken = "The saved Session worktree already has a live or pending owner pane";
    runtime.pending_startup_pm_tabs.clear();
    assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", left));
    assert!(
        !runtime.pm_place_is_still_taken(&context, left),
        "it is told"
    );
    runtime.retry_transient_pm_launch_failures();
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
    runtime.pending_startup_pm_tabs.clear();
    assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", taken));
    runtime.retry_transient_pm_launch_failures();
    assert!(runtime.pending_startup_pm_tabs.is_empty());
    assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
    assert!(
        runtime.pm_place_is_still_taken(&context, taken),
        "told once"
    );
    // The person closed its window meanwhile.
    runtime.keep_closed_pm_away(&context, "tab-1::other");
    assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
    runtime.keep_closed_pm_away(&context, "tab-1::pm");
    assert!(runtime.pending_pm_launch_retry_tabs.is_empty());

    // It also comes back where gwt starts no Project Manager by itself.
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let registration = pm_registration_fixture("pm-1", &repo);
    gwt::pm_registry::try_register_pm(&prefs, registration, |_| false).unwrap();
    assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", left));
    let state = runtime.project_state(&context).unwrap();
    let comes_back = state.pm_to_bring_back.as_ref().unwrap();
    assert_eq!(comes_back.session, "pm-1");
    runtime.keep_closed_pm_away(&context, "tab-1::pm");
    let state = runtime.project_state(&context).unwrap();
    assert!(state.pm_to_bring_back.is_none());

    let busy = "Machine Agent census is uncertain; wait for its next observation";
    assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", busy));
    let state = runtime.project_state_mut(&context).unwrap();
    assert_eq!(state.pm_to_bring_back.take().unwrap().session, "pm-1");
    runtime.pending_pm_launch_retry_tabs.clear();

    // A start by hand takes the place of the one that waits.
    assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", left));
    assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Explicit);
    assert!(runtime.pending_pm_launch_retry_tabs.is_empty());
    runtime.set_pm_auto_start_events(&context, false);

    // A closed tab is not retried.
    runtime.pending_startup_pm_tabs.clear();
    assert!(runtime.record_pm_launch_failure(
        &context,
        "tab-1::pm",
        "Machine Agent census is uncertain; wait for its next observation",
    ));
    runtime.tabs.clear();
    runtime.retry_transient_pm_launch_failures();
    assert!(runtime.pending_startup_pm_tabs.is_empty());
}

/// clean-environment-bootstrap FR-003, AC-004 and AC-007: a PM whose tool is
/// not installed waits for it without an error, and starts once it is there.
#[test]
fn a_pm_without_its_tool_waits_quietly_and_starts_once_the_tool_is_installed() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").expect("project context");
    let tool = gwt::pm_registry::PmSettings::default()
        .launch_profile_with_agent_defaults(&repo)
        .agent_id;
    let tool = gwt_agent::resolve_agent_id(&tool).unwrap();
    let detail = format!(
        "{} installed runner failed its health check. installed executable not resolved. Install it and relaunch.",
        tool.display_name()
    );
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pending_pm_launches
        .insert("tab-1::pm".into(), context.project_root.clone());

    for _ in 0..2 {
        assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", &detail));
    }

    assert!(!runtime.pm_start_in_flight(&context));
    assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());
    let BackendEvent::PmStatus { start_block, .. } = runtime.pm_status_event(&context) else {
        panic!("expected a pm_status event");
    };
    let block = start_block.expect("the missing tool is named where the PM would be");
    assert!(block.reason.contains("is not installed on this computer"));
    assert!(block.reason.contains("the PM starts by itself"));
    assert!(block.reason.contains("Or run `"), "{}", block.reason);
    runtime.retry_transient_pm_launch_failures();
    assert!(runtime.pending_startup_pm_tabs.is_empty());

    let mut tools = runtime.launch_wizard_cache.supported_agents();
    for row in &mut tools {
        row.installed = row.id != tool.command();
    }
    runtime.start_pms_whose_tool_is_installed(&tools);
    assert!(
        runtime.pending_startup_pm_tabs.is_empty(),
        "another tool does not start it"
    );
    for row in &mut tools {
        row.installed = row.id == tool.command();
    }
    runtime.start_pms_whose_tool_is_installed(&tools);
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
    runtime.pending_startup_pm_tabs.clear();
    runtime.start_pms_whose_tool_is_installed(&tools);
    assert!(runtime.pending_startup_pm_tabs.is_empty(), "once");
}

/// agent-management FR-261: a PM that waits for the person's answer is no
/// error, keeps its conversation, and starts once they have answered.
#[test]
fn a_pm_waits_quietly_for_the_answer_to_the_notice_and_starts_after_it() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").expect("project context");
    gwt::execution_environments::mutate(|store| {
        store.register_account("claude");
        Ok(())
    })
    .unwrap();
    let signed_in = r#"{"oauthAccount":{"accountUuid":"fixture"}}"#;
    fs::write(temp.path().join(".claude.json"), signed_in).unwrap();
    let detail = gwt::pm_registry::project_manager_waits_for_a_yes(&repo, "claude")
        .expect("nobody answered yet");
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pending_pm_launches
        .insert("tab-1::pm".into(), context.project_root.clone());

    for _ in 0..2 {
        assert!(runtime.record_pm_launch_failure(&context, "tab-1::pm", &detail));
    }

    assert!(!runtime.pm_start_in_flight(&context));
    assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());
    let BackendEvent::PmStatus { start_block, .. } = runtime.pm_status_event(&context) else {
        panic!("expected a pm_status event");
    };
    let block = start_block.expect("the PM says what it waits for");
    assert!(block.reason.contains("gwt's Home"), "{}", block.reason);
    let feedback = super::super::RestoreLaunchFeedback {
        source: None,
        source_session_id: "conversation".into(),
        origin: super::super::startup::RestoreOrigin::Automatic,
        placeholder_existed: false,
        placeholders: Vec::new(),
    };
    assert_eq!(
        runtime.pm_ensure_after_restore_refusal(
            &context,
            "tab-1::pm",
            &detail,
            None,
            Some(&feedback)
        ),
        None,
        "it says nothing against the conversation"
    );
    runtime.retry_transient_pm_launch_failures();
    runtime.start_pms_that_need_no_answer();
    assert!(runtime.pending_startup_pm_tabs.is_empty(), "still asked");

    gwt::bypass_notice::answer(&gwt::bypass_notice::BypassAnswer {
        account_id: "claude".into(),
        owner: gwt::bypass_notice::question().unwrap().owner,
        accept: false,
    })
    .unwrap();
    runtime.start_pms_that_need_no_answer();
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
    assert_eq!(
        runtime.queued_pm_ensure_trigger("tab-1"),
        super::super::pm::PmEnsureTrigger::Explicit,
        "also where nothing starts it by itself"
    );
    runtime.pending_startup_pm_tabs.clear();
    runtime.start_pms_that_need_no_answer();
    assert!(runtime.pending_startup_pm_tabs.is_empty(), "once");
}

/// Issue #7696 AC-2/AC-4: after the 9.175.1 update restart the PM restore was
/// refused for a transient capacity reason, but the failed pane stayed as an
/// Error window and kept its `pending_pm_launches` entry. The retry read that
/// entry as a launch still in flight and deferred itself on every tick, so the
/// project stayed without a PM until a human touched it (27 minutes).
#[test]
fn issue_7696_failed_pm_launch_does_not_block_its_transient_retry() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").expect("project context");
    // Production only reports a PM launch failure for a tracked PM launch.
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pending_pm_launches
        .insert("tab-1::pm".into(), context.project_root.clone());

    assert!(runtime.record_pm_launch_failure(
        &context,
        "tab-1::pm",
        "Machine Agent capacity observation is unavailable; wait for the next fresh measurement",
    ));
    runtime.retry_transient_pm_launch_failures();

    assert_eq!(
        runtime.pending_startup_pm_tabs,
        vec!["tab-1".to_string()],
        "the failed launch is no longer in flight; the scheduled tick must retry the PM"
    );
}

#[test]
fn restart_pm_agent_carries_only_the_exact_conversation_into_a_new_launch() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("pm");
    let mut source = gwt_agent::Session::new(worktree.clone(), "work", gwt_agent::AgentId::Codex);
    source.agent_session_id = Some("old-conversation".into());
    source.save(temp.path()).unwrap();
    let mut profile = gwt::pm_registry::PmLaunchProfile::default_profile();
    profile.agent_id = "codex".into();
    let restart = Some((temp.path(), source.id.as_str()));
    let (config, reason) =
        AppRuntime::pm_launch_config_with_restart(&worktree, &profile, restart, None);
    assert!(reason.is_none());
    assert!(config
        .args
        .windows(2)
        .any(|pair| pair == ["resume", "old-conversation"]));
    assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
    assert_eq!(
        config.resume_session_id.as_deref(),
        Some("old-conversation")
    );
    assert_eq!(
        config.predecessor_session_id.as_deref(),
        Some(source.id.as_str())
    );
    assert!(!config.env_vars.contains_key("GWT_AGENT_RESERVATION_ID"));

    profile.agent_id = "claude".into();
    let (changed, reason) =
        AppRuntime::pm_launch_config_with_restart(&worktree, &profile, restart, None);
    assert!(reason.is_some());
    assert_eq!(changed.session_mode, gwt_agent::SessionMode::Normal);
    assert!(changed.resume_session_id.is_none());
}

#[test]
fn restart_pm_agent_keeps_the_worktree_and_respawns() {
    check_pm_restart(false, false, false, None);
}

#[test]
fn restart_pm_agent_defaults_to_resume_and_retries_a_refusal_once() {
    check_pm_restart(true, true, false, Some(RestartFailure::Cleaned));
}

#[test]
fn restart_pm_agent_does_not_retry_before_cleanup() {
    check_pm_restart(true, true, false, Some(RestartFailure::CleanupPending));
}

#[test]
fn restart_pm_agent_announces_registered_resume_after_cleanup() {
    check_pm_restart(true, true, false, Some(RestartFailure::Registered));
}

#[test]
fn restart_pm_agent_explicit_new_skips_the_saved_conversation() {
    check_pm_restart(true, true, true, None);
}

#[test]
fn restart_pm_agent_without_native_handle_starts_a_new_conversation() {
    check_pm_restart(true, false, false, None);
}

/// Issue #8623: the owner refused to resume the registered PM for a reason a
/// retry cannot change (here: the saved Session lost its restore mark). The
/// registration must not stay behind to be refused again on every automatic
/// start; the PM takes the same path as Restart instead.
#[test]
fn unresumable_registered_pm_is_restarted_instead_of_retried() {
    check_refused_automatic_pm_resume(false, true, false);
}

/// Issue #8623 (6th): the saved conversation never recorded its Claude
/// account, so it cannot resume under any account. The restart goes straight
/// to a new conversation instead of a resume the launch would refuse.
#[test]
fn registered_pm_without_a_conversation_account_restarts_in_a_new_conversation() {
    check_refused_automatic_pm_resume(false, false, false);
}

/// Issue #8121: an agent that exits before it records a conversation is
/// refused on every resume, and each restart registers a new Session with a
/// zero crash count. The first restart is immediate; the next ones wait, stay
/// queued for the scheduled tick, and leave a human Restart available.
#[test]
fn a_pm_that_keeps_ending_waits_before_the_next_automatic_start() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").expect("project context");
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let refuse = |runtime: &mut AppRuntime, session: &str| {
        gwt::pm_registry::try_register_pm(
            &prefs_path,
            pm_registration_fixture(session, &repo),
            |_| false,
        )
        .expect("register the restarted PM");
        runtime.pm_ensure_after_restore_refusal(
            &context,
            "tab-1::agent-1",
            "The saved Session has no native conversation handle",
            None,
            Some(&super::super::RestoreLaunchFeedback {
                source: None,
                source_session_id: session.into(),
                origin: super::super::startup::RestoreOrigin::Automatic,
                placeholder_existed: true,
                placeholders: Vec::new(),
            }),
        )
    };

    assert!(matches!(
        refuse(&mut runtime, "pm-1"),
        Some(super::super::pm::PmEnsureTrigger::Restart(Some(source))) if source == "pm-1"
    ));
    assert!(runtime.pending_pm_launch_retry_tabs.is_empty());

    assert!(
        refuse(&mut runtime, "pm-2").is_none(),
        "the second restart in a row waits"
    );
    runtime.retry_transient_pm_launch_failures();
    assert!(runtime.pending_startup_pm_tabs.is_empty());
    assert_eq!(
        runtime.pending_pm_launch_retry_tabs,
        vec!["tab-1".to_string()],
        "the start stays queued until its wait is over"
    );
    assert!(matches!(
        runtime.queued_pm_ensure_trigger("tab-1"),
        super::super::pm::PmEnsureTrigger::Automatic
    ));

    // The registration is gone, so the wait must not forget which conversation
    // the restart was for.
    runtime
        .project_state_mut(&context)
        .expect("project state")
        .pm_fallback_restarts
        .end_wait();
    runtime.retry_transient_pm_launch_failures();
    assert_eq!(runtime.pending_startup_pm_tabs, vec!["tab-1".to_string()]);
    assert!(matches!(
        runtime.queued_pm_ensure_trigger("tab-1"),
        super::super::pm::PmEnsureTrigger::Restart(Some(source)) if source == "pm-2"
    ));
    assert!(matches!(
        runtime.queued_pm_ensure_trigger("tab-1"),
        super::super::pm::PmEnsureTrigger::Automatic
    ));
}

/// pm-agent AS-PM-RESTART-FAST-EXIT: the tool deleted the conversation. It is
/// not opened again, the next one knows whose place it takes, and only the
/// first start in a row comes at once.
#[test]
fn a_pm_whose_conversation_is_gone_starts_a_new_one_and_does_not_spin() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let context = runtime.project_context("tab-1").expect("project context");
    let gone = |runtime: &mut AppRuntime, session: &str| {
        runtime.owner_pm_lifecycle_events(
            &context,
            gwt::project_runtime::pm_delivery::PmLifecycleOutcome {
                session_id: session.into(),
                deregistered: true,
                respawn: true,
                conversation_is_gone: true,
                prefs: Default::default(),
            },
        );
        let state = runtime.project_state(&context).unwrap();
        let left = state.pm_fallback_restarts.left_behind();
        assert_eq!(left, Some(session));
        std::mem::take(
            &mut runtime
                .project_state_mut(&context)
                .unwrap()
                .pending_pm_worktree_preparations,
        )
        .len()
    };
    assert_eq!(gone(&mut runtime, "pm-1"), 1, "a new one starts at once");
    assert!(runtime.pending_pm_launch_retry_tabs.is_empty());
    for _ in 0..3 {
        assert_eq!(gone(&mut runtime, "pm-2"), 0, "the next one waits");
        assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
        runtime.retry_transient_pm_launch_failures();
        assert!(runtime.pending_startup_pm_tabs.is_empty());
    }
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_fallback_restarts
        .end_wait();
    runtime.retry_transient_pm_launch_failures();
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
}

/// A PM that waits after crashes comes back by itself once its wait is over.
#[test]
fn a_crashed_pm_is_kept_in_the_queue_until_its_wait_is_over() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").expect("project context");
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let mut registration = pm_registration_fixture("pm-1", &repo);
    registration.consecutive_crashes = 2;
    registration.next_not_before = Some("2999-01-01T00:00:00Z".into());
    gwt::pm_registry::try_register_pm(&path, registration, |_| false).unwrap();
    let prefs = gwt::pm_registry::load_pm_prefs(&path).unwrap();
    runtime.owner_pm_lifecycle_events(
        &context,
        gwt::project_runtime::pm_delivery::PmLifecycleOutcome {
            session_id: "pm-1".into(),
            deregistered: false,
            respawn: false,
            conversation_is_gone: false,
            prefs: Box::new(prefs),
        },
    );
    runtime.retry_transient_pm_launch_failures();
    assert!(runtime.pending_startup_pm_tabs.is_empty());
    assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
    gwt::pm_registry::mutate_pm_prefs(&path, |prefs| {
        prefs.registration.as_mut().unwrap().next_not_before = Some("2020-01-01T00:00:00Z".into());
    })
    .unwrap();
    runtime.retry_transient_pm_launch_failures();
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
}

/// A refusal the owner marks retryable keeps the registration: the next
/// automatic start retries the same conversation.
#[test]
fn retryable_registered_pm_resume_refusal_keeps_the_registration() {
    check_refused_automatic_pm_resume(true, true, false);
}

#[test]
fn unregistered_pm_restore_returns_to_automatic_ensure() {
    check_refused_automatic_pm_resume(false, true, true);
}

fn check_refused_automatic_pm_resume(retryable: bool, recorded_account: bool, unregistered: bool) {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let pm_worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(pm_worktree.parent().expect("parent")).expect("pm dir");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "--detach",
            pm_worktree.to_str().expect("pm worktree path"),
        ],
    );
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1".to_string();
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &pm_worktree),
        |_| false,
    )
    .expect("seed registration");
    let config = AppRuntime::pm_new_launch_config(&repo, &pm_worktree).unwrap();
    let mut previous = gwt_agent::Session::new(&pm_worktree, "", config.agent_id);
    previous.id = "pm-session-live".into();
    previous.agent_member_id = config.env_vars.get("GWT_PM_EXPECTED_MEMBER_ID").cloned();
    previous.agent_session_id = Some("previous-conversation".into());
    previous.execution_account = recorded_account.then(|| resumable_claude_account(temp.path()));
    assert!(!previous.restore_window_on_startup);
    previous.save(&runtime.sessions_dir).unwrap();

    // The automatic resume of the registered PM is in flight on this window.
    let context = runtime.test_context();
    runtime
        .project_state_mut(&context)
        .expect("project state")
        .pending_pm_launches
        .insert(window_id.clone(), repo.clone());
    let generation = 7;
    runtime
        .window_lifecycle_generations
        .lock()
        .unwrap()
        .insert(window_id.clone(), generation);
    let client_cell: super::super::RemoteLaunchClientCell = Arc::new(Mutex::new(None));
    let cancel_ack = Arc::new(tokio::sync::Mutex::new(
        super::super::RemoteLaunchCancellation::acknowledged_for_test(),
    ));
    runtime.pending_launch_completions.insert(
        window_id.clone(),
        super::super::launch::PendingLaunchCompletion {
            generation,
            context: Some(context.clone()),
            current: Arc::new(AtomicBool::new(true)),
            launch_in_flight: true,
            operation_id: "op-resume".into(),
            owner_pane_id: "owner-resume".into(),
            client_cell: client_cell.clone(),
            cancel_ack: cancel_ack.clone(),
            pm_restart_resume: false,
            manual_request: None,
            manual_wizard: None,
        },
    );
    if unregistered {
        gwt::pm_registry::deregister_pm(&prefs_path, "pm-session-live").unwrap();
    }
    let message = "The saved Session is no longer marked for restore".to_string();
    let events =
        runtime.handle_remote_owner_launch_complete(super::super::RemoteOwnerLaunchComplete {
            context,
            window_id,
            generation,
            owner_pane_id: "owner-resume".into(),
            operation_id: "op-resume".into(),
            client_cell,
            cancel_ack,
            restore_refusal: Some(super::super::RemoteRestoreRefusal {
                message: message.clone(),
                code: if unregistered {
                    "unregistered_pm"
                } else {
                    "window_closed"
                }
                .into(),
                remove_placeholder: false,
                source_session_id: "pm-session-live".into(),
                retryable,
                canonical_rows: None,
            }),
            restore_feedback: Some(super::super::RestoreLaunchFeedback {
                source: Some(Box::new(gwt_agent::Session::new(
                    "/tmp/pm/worktree",
                    "work",
                    gwt_agent::AgentId::ClaudeCode,
                ))),
                source_session_id: "pm-session-live".into(),
                origin: super::super::startup::RestoreOrigin::Automatic,
                placeholder_existed: true,
                placeholders: Vec::new(),
            }),
            result: Err(message),
        });

    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).unwrap();
    if retryable {
        assert_eq!(
            prefs
                .registration
                .map(|registration| registration.session_id),
            Some("pm-session-live".to_string()),
            "a retryable refusal keeps the registered conversation"
        );
        return;
    }
    assert!(
        prefs.registration.is_none(),
        "a refusal that cannot change must release the registration instead of keeping it for the next refusal"
    );
    assert!(
        prefs.start_block.is_none(),
        "the PM is starting again, so no start block may remain"
    );
    assert!(!events.is_empty(), "the restart must produce events");
    assert!(
        !events.iter().any(|event| matches!(&event.event,
            BackendEvent::SchedulerToast { message, .. } if message.starts_with("Agent restore failed"))),
        "one thing that happened is told once"
    );
    let events = drain_pm_worktree_preparation(&mut runtime, &recorded_events);
    let pending: Vec<_> = runtime
        .pending_launch_completions
        .values()
        .map(|pending| pending.pm_restart_resume)
        .collect();
    assert_eq!(
        pending,
        vec![recorded_account && !unregistered],
        "a resumable conversation resumes through the Restart path; one without its account starts a new conversation"
    );
    assert_eq!(
        events.iter().any(|event| matches!(&event.event,
            BackendEvent::SchedulerToast { message, .. }
                if message.contains("original conversation account") && message.contains("new conversation")
        )),
        !recorded_account,
        "starting a new conversation must say why the saved one was not resumed"
    );
}

/// The account a resumable Claude Code conversation records (Issue #8623).
fn resumable_claude_account(home: &Path) -> gwt_agent::ExecutionAccount {
    gwt_agent::ExecutionAccount {
        account_id: "claude-1".into(),
        env_key: "CLAUDE_CONFIG_DIR".into(),
        credential_home: Some(home.join("claude-1").display().to_string()),
        owner_identity: None,
    }
}

const NO_TOOL: &str =
    "Claude Code installed runner failed its health check: installed executable not resolved";

/// What is queued to start each time the tools are listed with Claude Code
/// among them.
fn starts_once_claude_is_installed(runtime: &mut AppRuntime) -> [Vec<String>; 2] {
    let mut tools = runtime.launch_wizard_cache.supported_agents();
    for row in &mut tools {
        row.installed = row.id == "claude";
    }
    [(); 2].map(|()| {
        runtime.start_pms_whose_tool_is_installed(&tools);
        std::mem::take(&mut runtime.pending_startup_pm_tabs)
    })
}

/// launch-resolver FR-039: a refusal that passes by itself says nothing against
/// the conversation, so the next start goes on with it. Who starts that one goes
/// by the setting. Each case prepares a project of its own, so the tests below
/// take two each and stay far from the time limit of a test.
fn a_restart_refused_for_now_keeps_its_conversation(
    detail: &'static str,
    cases: &[(bool, bool)],
) {
    for &(cleaned, auto_start) in cases {
        eprintln!("{detail}, cleaned: {cleaned}, auto_start: {auto_start}");
        let failure = RestartFailure::ForNow {
            detail,
            cleaned,
            auto_start,
        };
        check_pm_restart(true, true, false, Some(failure));
    }
}

const NO_CAPACITY: &str =
    "Machine Agent capacity observation is unavailable; wait for the next fresh measurement";

#[test]
fn a_restart_refused_for_want_of_room_keeps_its_conversation() {
    a_restart_refused_for_now_keeps_its_conversation(NO_CAPACITY, &[(true, false), (false, false)]);
}

#[test]
fn a_restart_refused_for_want_of_room_with_auto_start_keeps_its_conversation() {
    a_restart_refused_for_now_keeps_its_conversation(NO_CAPACITY, &[(true, true), (false, true)]);
}

#[test]
fn a_restart_refused_for_its_place_keeps_its_conversation() {
    for detail in [
        "The saved Session worktree already has a live or pending owner pane",
        "the canonical PM worktree is still closing or requires reconciliation",
    ] {
        a_restart_refused_for_now_keeps_its_conversation(detail, &[(true, false)]);
    }
}

#[test]
fn a_restart_refused_for_a_reservation_keeps_its_conversation() {
    let detail = "PM A retains a live or unknown reservation; resume its conversation or stop it first";
    a_restart_refused_for_now_keeps_its_conversation(detail, &[(true, false), (false, true)]);
}

#[test]
fn a_restart_refused_without_its_tool_keeps_its_conversation() {
    a_restart_refused_for_now_keeps_its_conversation(NO_TOOL, &[(false, false), (false, true)]);
}

/// The same for a move to another account, whose launch opens a copy. Once a
/// refusal speaks against the conversation, it is only handed over.
#[test]
fn a_move_refused_for_now_still_takes_its_conversation_along() {
    use gwt_core::usage::{account_limits, LimitObservation, UsageProvider};
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    fs::create_dir_all(temp.path().join(".claude/projects/p")).unwrap();
    let notice = r#"{"skipDangerousModePermissionPrompt":true}"#;
    fs::write(temp.path().join(".claude/settings.json"), notice).unwrap();
    let (_, (first, second)) = gwt::execution_environments::mutate(|store| {
        let first = store.register_account("claude").unwrap().id.clone();
        Ok((first, store.add_pool_account("claude")?))
    })
    .unwrap();
    fs::write(
        Path::new(second.credential_home.as_ref().unwrap()).join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
    )
    .unwrap();
    let limit = account_limits::AccountLimit {
        provider: UsageProvider::ClaudeCode,
        account_id: first.clone(),
        observation: LimitObservation {
            detected_at: gwt_core::timestamp::UtcTimestamp::now(),
            resets_at: Some("2999-01-01T00:00:00Z".parse().unwrap()),
            series: None,
        },
    };
    account_limits::record_account_limit(&account_limits::account_limits_path(), limit).unwrap();

    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let mut session = gwt_agent::Session::new(&worktree, "", gwt_agent::AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".into());
    session.execution_account = Some(gwt_agent::ExecutionAccount {
        account_id: first,
        env_key: "CLAUDE_CONFIG_DIR".into(),
        credential_home: None,
        owner_identity: None,
    });
    session.save(&runtime.sessions_dir).unwrap();
    let reply = serde_json::json!({
        "type": "assistant", "uuid": "m0", "sessionId": "conversation", "cwd": worktree,
        "timestamp": "2026-12-25T01:00:00Z",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "Done."}],
            "usage": {"input_tokens": 10, "output_tokens": 5}},
    });
    let transcript = temp.path().join(".claude/projects/p/conversation.jsonl");
    fs::write(transcript, format!("{reply}\n")).unwrap();
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let registration = pm_registration_fixture(&session.id, &worktree);
    gwt::pm_registry::try_register_pm(&prefs, registration, |_| false).unwrap();
    gwt::pm_registry::set_pm_auto_start(&repo, true).unwrap();
    let started_over = || {
        let prefs = gwt::pm_registry::load_pm_prefs(&prefs).unwrap();
        prefs.new_conversations.len()
    };
    let context = runtime.test_context();
    let refuse = |runtime: &mut AppRuntime, detail: &str, cleaned: bool, looks_again: bool| {
        let launches = &runtime.pending_launch_completions;
        let (id, pending) = launches.iter().next().expect("a launch");
        let mut cancellation = super::super::RemoteLaunchCancellation::acknowledged_for_test();
        if !cleaned {
            cancellation.acknowledgement = Some(Err("cleanup pending".into()));
        }
        let refused = super::super::RemoteOwnerLaunchComplete {
            context: context.clone(),
            window_id: id.clone(),
            generation: pending.generation,
            owner_pane_id: pending.owner_pane_id.clone(),
            operation_id: pending.operation_id.clone(),
            client_cell: pending.client_cell.clone(),
            cancel_ack: std::sync::Arc::new(tokio::sync::Mutex::new(cancellation)),
            restore_refusal: None,
            restore_feedback: None,
            result: Err(detail.into()),
        };
        runtime.pending_pm_launch_retry_tabs.clear();
        runtime.handle_remote_owner_launch_complete(refused);
        assert!(!runtime.pm_start_in_flight(&context));
        let looks = !runtime.pending_pm_launch_retry_tabs.is_empty();
        assert_eq!(looks, looks_again, "{detail}");
        // Only what waited for the tool starts with it, and once.
        let [first, second] = starts_once_claude_is_installed(runtime);
        assert_eq!(first == ["tab-1"], detail == NO_TOOL, "{detail}");
        assert!(second.is_empty(), "once");
        runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);
        drain_pm_worktree_preparation(runtime, &recorded_events);
        assert_eq!(runtime.pending_launch_completions.len(), 1);
    };

    runtime.restart_pm(&context, false).unwrap();
    drain_pm_worktree_preparation(&mut runtime, &recorded_events);
    assert_eq!(started_over(), 0, "the first launch opens a copy");
    let capacity = "Machine Agent census is uncertain; wait for the next fresh measurement";
    let closing = "the canonical PM worktree is still closing or requires reconciliation";
    for (detail, cleaned, looks_again) in [
        (capacity, true, true),
        // What may be left of the refused launch could still start.
        (capacity, false, false),
        // Nothing was started yet.
        (closing, false, true),
        (closing, true, true),
        // It waits for the tool instead.
        (NO_TOOL, false, false),
    ] {
        refuse(&mut runtime, detail, cleaned, looks_again);
        assert_eq!(started_over(), 0, "and so does the next");
    }
    refuse(&mut runtime, "Original account unavailable", true, false);
    assert_eq!(started_over(), 1, "a new conversation");
}

/// A Codex PM waits at most 30 seconds for one command (pm-agent FR-225), also
/// an older one in the project's own checkout. That says nothing about how often
/// gwt tries to bring it back (AS-PM-RESTART-FAST-EXIT).
#[test]
fn the_short_wait_of_an_older_codex_pm_does_not_shorten_the_pause_before_its_next_start() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let mut session = gwt_agent::Session::new(&repo, "", gwt_agent::AgentId::Codex);
    session.agent_session_id = Some("conversation".into());
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.save(&runtime.sessions_dir).unwrap();
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let mut registration = pm_registration_fixture(&session.id, &repo);
    registration.agent_id = "codex".into();
    gwt::pm_registry::try_register_pm(&prefs, registration, |_| false).unwrap();
    gwt::pm_registry::set_pm_auto_start(&repo, true).unwrap();

    let context = runtime.test_context();
    let taken = "The saved Session worktree already has a live or pending owner pane";
    let refuse = |runtime: &mut AppRuntime| {
        let launches = &runtime.pending_launch_completions;
        let (id, pending) = launches.iter().next().expect("a launch");
        let cancellation = super::super::RemoteLaunchCancellation::acknowledged_for_test();
        let refused = super::super::RemoteOwnerLaunchComplete {
            context: context.clone(),
            window_id: id.clone(),
            generation: pending.generation,
            owner_pane_id: pending.owner_pane_id.clone(),
            operation_id: pending.operation_id.clone(),
            client_cell: pending.client_cell.clone(),
            cancel_ack: std::sync::Arc::new(tokio::sync::Mutex::new(cancellation)),
            restore_refusal: None,
            restore_feedback: None,
            result: Err(taken.into()),
        };
        runtime.handle_remote_owner_launch_complete(refused);
        assert!(!runtime.pm_start_in_flight(&context));
    };
    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);
    refuse(&mut runtime);

    let mut starts = Vec::new();
    for at in 0..=120 {
        runtime.retry_transient_pm_launch_failures();
        let mut budget = super::super::GuiSliceBudget::production();
        runtime.startup_pm_ensure_slice(&mut budget);
        if runtime.pm_start_in_flight(&context) {
            starts.push(at * 10);
            let config = super::super::launch_config_from_persisted_session(&session);
            let waits = config.args.iter().filter(|arg| arg.contains("max_timeout"));
            assert_eq!(
                waits.collect::<Vec<_>>(),
                ["background_terminal_max_timeout=30000"]
            );
            refuse(&mut runtime);
        }
        let state = runtime.project_state_mut(&context).unwrap();
        state.pm_place_looks.let_time_pass(Duration::from_secs(10));
    }
    assert_eq!(starts, [0, 30, 150, 450, 750, 1050]);
}

/// launch-resolver FR-039: what waits by the setting alone ends with it, and
/// with the window that the person closes. What a person asked for goes on.
#[test]
fn a_refused_restart_comes_back_only_while_it_is_wanted() {
    let detail = "Machine Agent census is uncertain; wait for the next fresh measurement";
    let update = None;
    let failure = RestartFailure::Unwanted { detail, update };
    check_pm_restart(true, true, false, Some(failure));
}

/// The same while the next start waits for an update of its tool: it comes back
/// once the update ends, and not at all where the person closed its window.
#[test]
fn a_refused_restart_that_waits_for_an_update_comes_back_after_it() {
    a_refused_restart_waits_for_an_update(false);
}

#[test]
fn a_refused_restart_that_waits_for_an_update_ends_with_its_window() {
    a_refused_restart_waits_for_an_update(true);
}

fn a_refused_restart_waits_for_an_update(closed: bool) {
    let detail = "Machine Agent census is uncertain; wait for the next fresh measurement";
    for asked in [false, true] {
        eprintln!("asked: {asked}, closed: {closed}");
        let update = Some((asked, closed));
        let failure = RestartFailure::Unwanted { detail, update };
        check_pm_restart(true, true, false, Some(failure));
    }
}

enum RestartFailure {
    /// `cleaned`: the owner confirms that nothing of the launch is left.
    ForNow {
        detail: &'static str,
        cleaned: bool,
        auto_start: bool,
    },
    /// Refused for now with auto-start on, and then not wanted any more.
    /// `update`: the next start waits for an update of its tool, whether a
    /// person asked for it, and whether they close its window meanwhile.
    Unwanted {
        detail: &'static str,
        update: Option<(bool, bool)>,
    },
    Cleaned,
    CleanupPending,
    Registered,
}

fn check_pm_restart(
    saved: bool,
    native_handle: bool,
    new_conversation: bool,
    failure_mode: Option<RestartFailure>,
) {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);

    let pending_request = failure_mode.as_ref().map(|_| {
        let snapshot = pm_request_task_fixture(&repo, true)
            .read()
            .unwrap()
            .unwrap();
        assert!(snapshot.pending.contains("synthetic-source"));
        snapshot
    });

    let pm_worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(pm_worktree.parent().expect("parent")).expect("pm dir");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "--detach",
            pm_worktree.to_str().expect("pm worktree path"),
        ],
    );

    let stopped = saved && (new_conversation || !native_handle);
    let tab = if stopped {
        sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[])
    } else {
        sample_project_tab_with_window_at(
            "tab-1",
            "agent-1",
            repo.clone(),
            WindowPreset::Agent,
            WindowProcessStatus::Running,
        )
    };
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1".to_string();
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.session_id = "pm-session-live".to_string();
    if !stopped {
        runtime
            .active_agent_sessions
            .insert(window_id.clone(), session);
    }
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &pm_worktree),
        |_| false,
    )
    .expect("seed registration");

    if saved {
        let config = AppRuntime::pm_new_launch_config(&repo, &pm_worktree).unwrap();
        let mut previous = gwt_agent::Session::new(&pm_worktree, "", config.agent_id);
        previous.id = "pm-session-live".into();
        previous.agent_member_id = config.env_vars.get("GWT_PM_EXPECTED_MEMBER_ID").cloned();
        previous.agent_session_id = native_handle.then(|| "previous-conversation".into());
        previous.execution_account = Some(resumable_claude_account(temp.path()));
        assert!(!previous.restore_window_on_startup);
        previous.save(&runtime.sessions_dir).unwrap();
    }
    if stopped {
        assert!(runtime.live_pm_window_id("pm-session-live").is_none());
        runtime.record_pm_launch_failure(
            &runtime.test_context(),
            &window_id,
            if native_handle {
                "The saved Session is no longer marked for restore"
            } else {
                "The saved Session has no native conversation handle"
            },
        );
    }
    let request = if new_conversation {
        serde_json::json!({"kind":"restart_pm_agent", "new_conversation":true})
    } else {
        serde_json::json!({"kind":"restart_pm_agent"})
    };
    runtime.handle_frontend_event(
        "client-1".to_string(),
        serde_json::from_value(request).unwrap(),
    );
    let check_duplicate = |runtime: &mut AppRuntime| {
        let status =
            serde_json::to_value(runtime.pm_status_event(&runtime.test_context())).unwrap();
        assert_eq!(
            status["is_starting"], true,
            "preparation and accepted pane launch are both starting"
        );
        assert_eq!(status["is_running"], false);
        if native_handle && !new_conversation {
            let rejected = runtime.handle_frontend_event(
                "client-1".into(),
                FrontendEvent::RestartPmAgent {
                    new_conversation: true,
                },
            );
            assert!(rejected.iter().any(|event| matches!((&event.target, &event.event),
                (DispatchTarget::Client(client), BackendEvent::PmRestartRejected { message, .. })
                    if client == "client-1" && message.contains("Restart request declined")
            )));
        }
    };
    // The first request has cleared registration. Both the queued
    // preparation and its subsequent owner launch still own the choice.
    check_duplicate(&mut runtime);
    let events = drain_pm_worktree_preparation(&mut runtime, &recorded_events);
    check_duplicate(&mut runtime);
    assert_eq!(
        events.iter().any(|event| matches!(&event.event,
            BackendEvent::SchedulerToast { message, .. }
                if message.contains("could not resume") && message.contains("new conversation")
        )),
        !native_handle && !new_conversation,
        "Restart must explain why the previous conversation could not be resumed"
    );
    assert!(!events.is_empty(), "restart must produce events");
    assert!(
        pm_worktree.exists(),
        "the PM worktree (and its notes) must survive a restart"
    );
    assert!(
        runtime.live_pm_window_id("pm-session-live").is_none(),
        "the old PM pane is gone"
    );
    let windows = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .clone();
    assert_eq!(windows.len(), 1, "exactly one PM pane after the restart");
    assert_eq!(windows[0].preset, WindowPreset::Agent);
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .len(),
        1,
        "the respawn registers the successor session at launch completion"
    );
    // The surviving pane is the freshly spawned one, not the closed pane left
    // behind: it is the window the pending PM launch is tracking.
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .contains_key(&crate::runtime_support::combined_window_id(
                "tab-1",
                &windows[0].id
            )),
        "the pane on the canvas must be the restart's new spawn"
    );
    assert!(
        events.iter().any(|outbound| matches!(
            outbound.event,
            BackendEvent::PmStatus {
                is_starting: true,
                is_running: false,
                ..
            }
        )),
        "the accepted launch must publish Starting"
    );
    let id = crate::runtime_support::combined_window_id("tab-1", &windows[0].id);
    let pending = &runtime.pending_launch_completions[&id];
    assert_eq!(
        pending.pm_restart_resume,
        native_handle && !new_conversation
    );
    assert!(gwt::pm_registry::load_pm_prefs(&prefs_path)
        .unwrap()
        .start_block
        .is_none());
    // The chat tells of a conversation that was left behind, and why.
    let told = || {
        gwt::pm_registry::load_pm_prefs(&prefs_path)
            .unwrap()
            .conversation_breaks()
            .into_iter()
            .map(|began| began.reason.expect("a reason"))
            .collect::<Vec<_>>()
    };
    match (new_conversation, native_handle) {
        (true, _) => assert_eq!(told(), ["You asked for a new conversation."]),
        (false, true) => assert!(told().is_empty(), "it goes on with its conversation"),
        (false, false) => assert_eq!(told().len(), 1),
    }
    if stopped {
        assert!(
            gwt_agent::Session::load(&runtime.sessions_dir.join("pm-session-live.toml")).is_ok()
        );
    }
    if let Some(RestartFailure::ForNow {
        detail,
        cleaned,
        auto_start,
    }) = failure_mode
    {
        gwt::pm_registry::set_pm_auto_start(&repo, auto_start).unwrap();
        let mut cancellation = super::super::RemoteLaunchCancellation::acknowledged_for_test();
        if !cleaned {
            cancellation.acknowledgement = Some(Err("cleanup pending".into()));
        }
        runtime.handle_remote_owner_launch_complete(super::super::RemoteOwnerLaunchComplete {
            context: runtime.test_context(),
            window_id: id,
            generation: pending.generation,
            owner_pane_id: pending.owner_pane_id.clone(),
            operation_id: pending.operation_id.clone(),
            client_cell: pending.client_cell.clone(),
            cancel_ack: std::sync::Arc::new(tokio::sync::Mutex::new(cancellation)),
            restore_refusal: None,
            restore_feedback: None,
            result: Err(detail.into()),
        });
        let context = runtime.test_context();
        assert!(!runtime.pm_start_in_flight(&context), "nothing at once");
        let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).unwrap();
        let no_tool = detail == NO_TOOL;
        let said = if no_tool {
            "is not installed on this computer"
        } else {
            detail
        };
        assert!(prefs.start_block.unwrap().reason.contains(said));
        let windows = &runtime.tab("tab-1").unwrap().workspace.persisted().windows;
        assert_eq!(windows.is_empty(), no_tool, "a PM that never ran leaves none");
        // The next look, and the project that is opened again.
        runtime.retry_transient_pm_launch_failures();
        let mut tabs = std::mem::take(&mut runtime.pending_startup_pm_tabs);
        if auto_start {
            // What may be left of the refused launch could still start, except
            // where the place was taken: then nothing was started.
            let looks_again = !no_tool && (cleaned || !detail.contains("capacity"));
            assert_eq!(tabs == ["tab-1"], looks_again, "it is looked at again");
            if !looks_again {
                // Nor does time alone start it.
                let state = runtime.project_state_mut(&context).unwrap();
                state.pm_fallback_restarts.let_time_pass(Duration::from_secs(3600));
                runtime.retry_transient_pm_launch_failures();
                assert!(runtime.pending_startup_pm_tabs.is_empty());
            }
        }
        // Only what waited for the tool starts with it, and once.
        let [first, second] = starts_once_claude_is_installed(&mut runtime);
        assert_eq!(first == ["tab-1"], no_tool);
        assert!(second.is_empty(), "once");
        tabs.extend(first);
        tabs.push("tab-1".into());
        for tab in tabs {
            let trigger = runtime.queued_pm_ensure_trigger(&tab);
            runtime.ensure_pm_agent_for_tab(&tab, trigger);
        }
        assert_eq!(runtime.pm_start_in_flight(&context), auto_start);
        if !auto_start {
            runtime.handle_frontend_event(
                "client-1".into(),
                FrontendEvent::RestartPmAgent {
                    new_conversation: false,
                },
            );
        }
        drain_pm_worktree_preparation(&mut runtime, &recorded_events);
        let launches = runtime.pending_launch_completions.values();
        let goes_on: Vec<bool> = launches.map(|launch| launch.pm_restart_resume).collect();
        assert_eq!(goes_on, [true], "one start, with the same conversation");
        assert!(told().is_empty(), "no new conversation was told of");
        return;
    }
    if let Some(RestartFailure::Unwanted { detail, update }) = failure_mode {
        use super::super::pm::PmEnsureTrigger;
        gwt::pm_registry::set_pm_auto_start(&repo, true).unwrap();
        let cancellation = super::super::RemoteLaunchCancellation::acknowledged_for_test();
        runtime.handle_remote_owner_launch_complete(super::super::RemoteOwnerLaunchComplete {
            context: runtime.test_context(),
            window_id: id.clone(),
            generation: pending.generation,
            owner_pane_id: pending.owner_pane_id.clone(),
            operation_id: pending.operation_id.clone(),
            client_cell: pending.client_cell.clone(),
            cancel_ack: std::sync::Arc::new(tokio::sync::Mutex::new(cancellation)),
            restore_refusal: None,
            restore_feedback: None,
            result: Err(detail.into()),
        });
        let context = runtime.test_context();
        assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
        if let Some((asked, closed)) = update {
            runtime.agent_maintenance.busy = true;
            if asked {
                runtime.restart_pm(&context, false).unwrap();
            } else {
                runtime.ensure_pm_agent_for_tab("tab-1", PmEnsureTrigger::Automatic);
            }
            drain_pm_worktree_preparation(&mut runtime, &recorded_events);
            assert!(runtime.pm_waits_for_agent_update("tab-1"));
            if closed {
                runtime.close_window_events(&id);
            }
            runtime.handle_supported_agent_maintenance_complete(
                super::super::agent_maintenance::AgentMaintenanceCompletion {
                    results: Vec::new(),
                    cache: None,
                    catalog: None,
                },
            );
            // The looks that come after it, too.
            for _ in 0..2 {
                runtime.retry_transient_pm_launch_failures();
                let mut budget = super::super::GuiSliceBudget::production();
                runtime.startup_pm_ensure_slice(&mut budget);
            }
            assert_eq!(runtime.pm_start_in_flight(&context), !closed);
            // Nor does a later look take up what was asked before.
            let trigger = runtime.queued_pm_ensure_trigger("tab-1");
            assert!(trigger == PmEnsureTrigger::Automatic);
            if !closed {
                drain_pm_worktree_preparation(&mut runtime, &recorded_events);
                let launches = runtime.pending_launch_completions.values();
                let goes_on: Vec<bool> = launches.map(|launch| launch.pm_restart_resume).collect();
                assert_eq!(goes_on, [true], "one start, with the same conversation");
            }
            return;
        }
        runtime.close_window_events(&id);
        assert!(
            runtime.pending_pm_launch_retry_tabs.is_empty(),
            "the person closed its window"
        );
        // The look by the setting, and then the one that a person asks for,
        // meet an update of the tool.
        runtime.agent_maintenance.busy = true;
        for by_hand in [false, true] {
            if by_hand {
                runtime.restart_pm(&context, false).unwrap();
            } else {
                runtime.ensure_pm_agent_for_tab("tab-1", PmEnsureTrigger::Automatic);
            }
            drain_pm_worktree_preparation(&mut runtime, &recorded_events);
            assert!(!runtime.pm_start_in_flight(&context));
            let trigger = runtime.queued_pm_ensure_trigger("tab-1");
            assert_eq!(
                trigger != PmEnsureTrigger::Automatic,
                by_hand,
                "the setting decides unless a person asked"
            );
        }
        return;
    }
    if let Some(mode) = failure_mode {
        if !matches!(mode, RestartFailure::Cleaned) {
            gwt::pm_registry::try_register_pm(
                &prefs_path,
                pm_registration_fixture("pm-session-live", &pm_worktree),
                |_| false,
            )
            .unwrap();
        }
        let mut cancellation = super::super::RemoteLaunchCancellation::acknowledged_for_test();
        let detail = if matches!(mode, RestartFailure::CleanupPending) {
            cancellation.acknowledgement = Some(Err("cleanup pending".into()));
            "Machine Agent capacity observation is unavailable; exact owner cleanup remains pending: cleanup pending"
        } else {
            "Original account unavailable"
        };
        let failure = super::super::RemoteOwnerLaunchComplete {
            context: runtime.test_context(),
            window_id: id,
            generation: pending.generation,
            owner_pane_id: pending.owner_pane_id.clone(),
            operation_id: pending.operation_id.clone(),
            client_cell: pending.client_cell.clone(),
            cancel_ack: std::sync::Arc::new(tokio::sync::Mutex::new(cancellation)),
            restore_refusal: None,
            restore_feedback: None,
            result: Err(detail.into()),
        };
        let events = runtime.handle_remote_owner_launch_complete(failure);
        if matches!(mode, RestartFailure::CleanupPending) {
            let state = runtime.project_state(&runtime.test_context()).unwrap();
            assert!(state.pending_pm_worktree_preparations.is_empty());
            assert!(state.pending_pm_launches.is_empty());
            assert!(runtime.pending_pm_launch_retry_tabs.is_empty());
            assert!(events.iter().any(|event| matches!(
                &event.event,
                BackendEvent::PmStatus {
                    is_starting: false,
                    start_block: Some(_),
                    ..
                }
            )));
        } else if matches!(mode, RestartFailure::Registered) {
            assert!(events.iter().any(|event| matches!(&event.event,
                BackendEvent::SchedulerToast { message, .. }
                    if message.contains("Original account unavailable") && message.contains("Resuming the registered conversation")
            )));
        } else {
            assert!(events.iter().any(|event| matches!(&event.event,
                BackendEvent::SchedulerToast { message, .. }
                    if message.contains("Original account unavailable") && message.contains("new conversation")
            )));
            drain_pm_worktree_preparation(&mut runtime, &recorded_events);
            let pending = &runtime.pending_launch_completions;
            assert_eq!(pending.len(), 1);
            assert!(!pending.values().next().unwrap().pm_restart_resume);
            assert_eq!(told(), ["Original account unavailable"]);
            // agent-seat-and-conversation FR-029: the new conversation is told
            // which one came before it, and so is a later start.
            let left_behind = |runtime: &AppRuntime| {
                let state = runtime.project_state(&runtime.test_context()).unwrap();
                state.pm_fallback_restarts.left_behind().map(str::to_string)
            };
            assert_eq!(left_behind(&runtime).as_deref(), Some("pm-session-live"));
            let config = AppRuntime::pm_launch_config_after(
                &repo,
                &pm_worktree,
                (&runtime.sessions_dir, "pm-session-live"),
            );
            assert_eq!(config.session_mode, gwt_agent::SessionMode::Normal);
            assert_eq!(
                config.env_vars[gwt::conversation_move::TOOK_OVER_FROM_ENV],
                "pm-session-live"
            );
            assert!(config
                .args
                .iter()
                .any(|text| text.contains("pm-session-live")));
            // The one that registers has read it.
            let next = pm_registration_fixture("pm-session-next", &pm_worktree);
            runtime.sync_pm_session_cache(&repo, Some(&next));
            assert_eq!(left_behind(&runtime), None);
        }
        let before = pending_request.expect("pending request before failed restart");
        let recovered = gwt_core::pm_request_tasks::TaskStore::for_repo(&repo)
            .read()
            .unwrap();
        assert_eq!(recovered.as_ref(), Some(&before));
    } else if !saved {
        let closed = runtime.close_window_events(&id);
        assert!(
            closed.iter().any(|event| matches!(
                event.event,
                BackendEvent::PmStatus {
                    is_starting: false,
                    is_running: false,
                    ..
                }
            )),
            "closing an unfinished PM must clear Starting"
        );
    }
}

#[test]
fn unqualified_pm_profile_write_returns_visible_refusal_without_creating_prefs() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let event = serde_json::from_value(serde_json::json!({"kind":"set_pm_launch_profile", "agent_id":"codex", "model":"legitimate-custom", "reasoning":"high"})).unwrap();
    let events = runtime.handle_frontend_event("client-1".into(), event);
    assert!(!gwt::pm_registry::pm_prefs_path_for_repo_path(&repo).exists());
    assert!(events
        .iter()
        .any(|event| serde_json::to_value(&event.event).unwrap()["kind"]
            == "pm_launch_profile_result"));
}

#[test]
fn unreadable_pm_status_never_fabricates_a_default_profile_or_token() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    fs::write(&prefs, b"unreadable pm settings").unwrap();
    let event = runtime.pm_status_event(&runtime.project_contexts()[0]);
    assert!(
        matches!(event, BackendEvent::PmStatus { available: false, profile_revision: None, configured_model: None, configured_agent_id, project_key, .. }
        if configured_agent_id.is_empty() && project_key == gwt_core::paths::project_scope_hash(&repo).as_str())
    );
    assert_eq!(fs::read(&prefs).unwrap(), b"unreadable pm settings");
    assert!(!gwt::scheduler_prefs_path_for_repo_path(&repo).exists());
}

#[test]
fn shared_roster_watcher_broadcasts_without_mutation_and_rejects_retired_context() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (tasks, queued) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = tasks;
    let roster = gwt::agent_names::read_project_roster(&repo, &runtime.sessions_dir).unwrap();
    let before = fs::read(gwt::agent_registry::path()).unwrap();
    let context = runtime.project_contexts()[0].clone();
    runtime.refresh_agent_roster_for_project(&context);
    drain_queued_blocking_tasks(&queued);
    let latest_refresh = || {
        recorded_events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|event| match recorded_project_payload(event) {
                UserEvent::AgentRosterRefreshed {
                    context,
                    foreground,
                    event,
                    ..
                } => Some((context.clone(), foreground.clone(), event.clone())),
                _ => None,
            })
            .expect("watcher worker returns its captured project and snapshot")
    };
    let (captured, foreground, event) = latest_refresh();
    assert_eq!(captured, context);
    let events = runtime.agent_roster_refreshed_events(&captured, &foreground, *event.clone());
    assert!(matches!(events.as_slice(), [OutboundEvent {
        target: DispatchTarget::Project(key),
        event: BackendEvent::AgentRoster { roster: view, request_id: None }, ..
    }] if key.as_str() == context.project_key.as_str() && view.members.len() == roster.members.len()));
    let mut retired = captured.clone();
    retired.generation += 1;
    assert!(runtime
        .agent_roster_refreshed_events(&retired, &foreground, *event.clone())
        .is_empty());
    assert_eq!(fs::read(gwt::agent_registry::path()).unwrap(), before);
    let rejected = runtime.agent_roster_events(
        &context,
        &"read-client".into(),
        gwt::agent_names::AgentRosterAction::Add {
            model: None,
            reasoning: None,
            agent_id: Some("codex".into()),
            name: None,
            pm_eligible: false,
        },
        None,
        Some("rejected-change".into()),
    );
    assert!(matches!(
        rejected[0].event,
        BackendEvent::AgentRosterError { .. }
    ));
    assert!(
        runtime
            .agent_roster_refreshed_events(&captured, &foreground, *event)
            .is_empty(),
        "a newer direct response invalidates an older background result"
    );

    assert!(runtime
        .agent_roster_events(
            &context,
            &"read-client".into(),
            gwt::agent_names::AgentRosterAction::Read,
            None,
            Some("fresh-read".into()),
        )
        .is_empty());
    // This background read starts after the direct request began. Its completion
    // must still be fenced when the direct receipt is delivered first.
    runtime.refresh_agent_roster_for_project(&context);
    drain_queued_blocking_tasks(&queued);
    let (_, during_foreground, during_event) = latest_refresh();
    let (pm_status_epoch, direct) = recorded_events
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match recorded_project_payload(event) {
            UserEvent::AgentRosterDispatchPrepared {
                pm_status_epoch,
                events,
                ..
            } => Some((pm_status_epoch.clone(), events.clone())),
            _ => None,
        })
        .expect("direct read returns its client receipt");
    assert!(direct.iter().all(
        |event| matches!(&event.target, DispatchTarget::Client(client) if client == "read-client")
    ));
    let direct_revision = direct
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::AgentRoster { roster, request_id }
                if request_id.as_deref() == Some("fresh-read") =>
            {
                Some(roster.revision)
            }
            _ => None,
        })
        .expect("direct receipt retains its request id");
    assert!(
        matches!(during_event.as_ref(), BackendEvent::AgentRoster { roster, .. }
        if roster.revision == direct_revision)
    );
    let direct = runtime.agent_roster_dispatch_prepared_events(&context, pm_status_epoch, direct);
    assert!(!runtime.agent_roster_refresh_is_current(&context, &during_foreground));
    for event in [
        *during_event,
        BackendEvent::AgentRosterError {
            project_key: context.project_key.to_string(),
            message: "old read failed".into(),
            request_id: None,
        },
    ] {
        assert!(runtime
            .agent_roster_refreshed_events(&context, &during_foreground, event)
            .is_empty());
    }
    // The existing queue reruns a mismatched completion so other clients also
    // receive the latest project-wide view after the direct client-only reply.
    runtime.refresh_agent_roster_for_project(&context);
    drain_queued_blocking_tasks(&queued);
    let (_, latest_foreground, latest_event) = latest_refresh();
    let mut foreign = context.clone();
    foreign.project_key = gwt_core::paths::project_scope_hash(&temp.path().join("foreign"));
    runtime.note_agent_roster_response(&foreign, &direct);
    runtime.invalidate_agent_roster_refreshes(&retired);
    assert!(
        runtime.agent_roster_refresh_is_current(&context, &latest_foreground),
        "foreign or retired scope must not rotate the current project's token"
    );
    let broadcast =
        runtime.agent_roster_refreshed_events(&context, &latest_foreground, *latest_event);
    assert!(matches!(broadcast.as_slice(), [OutboundEvent {
        target: DispatchTarget::Project(key), event: BackendEvent::AgentRoster { request_id: None, .. }, ..
    }] if key.as_str() == context.project_key.as_str()));
}

#[test]
fn ordinary_roster_read_refreshes_pm_profile_after_unavailable_retry() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (blocking_tasks, queued_tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = blocking_tasks;
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(&worktree).unwrap();
    let member = gwt::agent_registry::reserve_new_pm_member(
        &repo,
        &runtime.sessions_dir,
        &worktree,
        "read-profile-test",
    )
    .unwrap()
    .member;
    let roster = gwt::agent_names::read_project_roster(&repo, &runtime.sessions_dir).unwrap();
    let added = gwt::agent_names::mutate_project_roster(
        &repo,
        &runtime.sessions_dir,
        gwt::agent_names::AgentRosterAction::Add {
            model: None,
            reasoning: None,
            agent_id: Some("codex".into()),
            name: Some("Selected PM".into()),
            pm_eligible: true,
        },
        Some(roster.revision),
    )
    .unwrap();
    let selected = added.members.last().unwrap();
    assert_ne!(selected.agent_member_id, member.agent_member_id);
    let context = runtime.project_contexts()[0].clone();
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    // Leave the shared roster generation readable while the PM profile is invalid.
    let mut project: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    project["settings"] = serde_json::json!("unreadable PM profile");
    fs::write(&path, serde_json::to_vec(&project).unwrap()).unwrap();
    for (id, available, action) in [
        (
            "unknown-read",
            false,
            gwt::agent_names::AgentRosterAction::Read,
        ),
        (
            "repaired-read",
            true,
            gwt::agent_names::AgentRosterAction::Read,
        ),
        (
            "selected-profile",
            true,
            gwt::agent_names::AgentRosterAction::SelectPm {
                member_id: selected.agent_member_id.clone(),
            },
        ),
        (
            "stale-selection",
            true,
            gwt::agent_names::AgentRosterAction::SelectPm {
                member_id: member.agent_member_id.clone(),
            },
        ),
    ] {
        if id == "repaired-read" {
            gwt::pm_registry::save_pm_prefs(&path, &gwt::pm_registry::PmPrefs::default()).unwrap();
        }
        let expected_revision =
            matches!(action, gwt::agent_names::AgentRosterAction::SelectPm { .. })
                .then_some(added.revision);
        let registry_before = fs::read(gwt::agent_registry::path()).unwrap();
        assert!(runtime
            .handle_frontend_event(
                "read-client".into(),
                FrontendEvent::AgentRoster {
                    action,
                    expected_revision,
                    project_key: Some(context.project_key.to_string()),
                    request_id: Some(id.into()),
                }
            )
            .is_empty());
        let matches_request = |event: &UserEvent| {
            matches!(event, UserEvent::AgentRosterDispatchPrepared { events, .. } if events.iter().any(|event| matches!(&event.event,
            BackendEvent::AgentRoster { request_id: Some(request), .. } | BackendEvent::AgentRosterError { request_id: Some(request), .. } if request == id)))
        };
        drain_queued_blocking_tasks(&queued_tasks);
        let completion = recorded_events
            .lock()
            .unwrap()
            .iter()
            .find(|event| matches_request(event))
            .unwrap()
            .clone();
        let UserEvent::AgentRosterDispatchPrepared {
            context: captured,
            pm_status_epoch,
            events,
        } = completion
        else {
            unreachable!()
        };
        assert_eq!(captured, context);
        let events =
            runtime.agent_roster_dispatch_prepared_events(&captured, pm_status_epoch, events);
        assert!(events.iter().all(
            |event| matches!(&event.target, DispatchTarget::Client(client) if client == "read-client")
        ));
        let roster = events.iter().find_map(|event| match &event.event {
            BackendEvent::AgentRoster { roster, .. } => Some(roster),
            _ => None,
        });
        if id == "stale-selection" {
            assert!(roster
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("changed"));
            assert!(events
                .iter()
                .all(|event| !matches!(event.event, BackendEvent::PmStatus { .. })));
            assert_eq!(
                fs::read(gwt::agent_registry::path()).unwrap(),
                registry_before
            );
            continue;
        }
        if id == "selected-profile" {
            assert!(roster.unwrap().error.is_none());
        }
        let status = events
            .iter()
            .find_map(|event| match &event.event {
                BackendEvent::PmStatus { .. } => Some(&event.event),
                _ => None,
            })
            .expect("Read and successful PM selection must refresh the PM editor");
        match status {
            BackendEvent::PmStatus {
                project_key,
                available: actual,
                configured_member_id,
                profile_revision,
                running_member_id,
                ..
            } => {
                assert_eq!(project_key, context.project_key.as_str());
                assert_eq!(*actual, available);
                assert!(running_member_id.is_none());
                if available {
                    assert_eq!(
                        configured_member_id.as_deref(),
                        Some(if id == "selected-profile" {
                            selected.agent_member_id.as_str()
                        } else {
                            member.agent_member_id.as_str()
                        })
                    );
                    assert!(profile_revision.is_some());
                } else {
                    assert!(profile_revision.is_none());
                }
            }
            _ => unreachable!(),
        }
    }
    let capture_read =
        |runtime: &mut AppRuntime, read_context: &super::super::ProjectContext, id: &str| {
            assert!(runtime
                .agent_roster_events(
                    read_context,
                    &"read-client".into(),
                    gwt::agent_names::AgentRosterAction::Read,
                    None,
                    Some(id.into()),
                )
                .is_empty());
            drain_queued_blocking_tasks(&queued_tasks);
            recorded_events
                .lock()
                .unwrap()
                .iter()
                .find(|event| {
                    matches!(event, UserEvent::AgentRosterDispatchPrepared { events, .. }
                if events.iter().any(|event| matches!(&event.event,
                    BackendEvent::AgentRoster { request_id: Some(request), .. }
                    if request == id)))
                })
                .unwrap()
                .clone()
        };
    let dispatch_read = |runtime: &mut AppRuntime, completion: UserEvent| {
        let UserEvent::AgentRosterDispatchPrepared {
            context,
            pm_status_epoch,
            events,
        } = completion
        else {
            panic!("expected prepared roster completion")
        };
        runtime.agent_roster_dispatch_prepared_events(&context, pm_status_epoch, events)
    };
    let save_profile = |runtime: &mut AppRuntime,
                        write_context: &super::super::ProjectContext,
                        request: &str,
                        expected: String,
                        profile| {
        let saved = runtime.set_pm_launch_profile_events(
            write_context,
            &"read-client".into(),
            super::super::pm::PmProfileEdit {
                project_key: Some(write_context.project_key.to_string()),
                member_id: Some(selected.agent_member_id.clone()),
                request_id: Some(request.into()),
                expected_profile_revision: Some(expected),
                profile,
            },
        );
        saved
            .iter()
            .find_map(|event| match (&event.target, &event.event) {
                (
                    DispatchTarget::Client(client),
                    BackendEvent::PmLaunchProfileResult {
                        success: true,
                        request_id: Some(id),
                        profile_revision: Some(revision),
                        ..
                    },
                ) if client == "read-client" && id == request => Some(revision.clone()),
                _ => None,
            })
            .expect("qualified real writer must acknowledge the saved profile")
    };
    // Materialize A through the writer so the later A -> B -> A has the exact
    // original content identity, including the optional persisted profile.
    let initial = gwt::pm_registry::load_pm_prefs(&path).unwrap();
    let revision_a = save_profile(
        &mut runtime,
        &context,
        "save-profile-a",
        gwt::pm_registry::pm_profile_revision(&initial),
        initial.settings.launch_profile_or_default(),
    );
    let profile_a = gwt::pm_registry::load_pm_prefs(&path).unwrap();
    let read_a = capture_read(&mut runtime, &context, "before-profile-save");
    assert!(
        matches!(&read_a, UserEvent::AgentRosterDispatchPrepared { events, .. }
        if events.iter().any(|event| matches!(&event.event,
            BackendEvent::PmStatus { profile_revision: Some(revision), .. }
            if revision == &revision_a)))
    );
    let mut profile_b = profile_a.settings.launch_profile_or_default();
    profile_b.agent_id = if profile_b.agent_id == "claude" {
        "codex"
    } else {
        "claude"
    }
    .into();
    profile_b.model = None;
    profile_b.reasoning = None;
    assert_ne!(profile_b, profile_a.settings.launch_profile_or_default());
    let revision_b = save_profile(
        &mut runtime,
        &context,
        "save-profile-b",
        revision_a.clone(),
        profile_b,
    );
    assert_ne!(revision_b, revision_a);
    let UserEvent::AgentRosterDispatchPrepared {
        events: captured_events,
        ..
    } = &read_a
    else {
        unreachable!()
    };
    let receipt_a = serde_json::to_value(&captured_events[0].event).unwrap();
    let delivered = dispatch_read(&mut runtime, read_a);
    assert!(
        delivered
            .iter()
            .all(|event| !matches!(event.event, BackendEvent::PmStatus { .. })),
        "an in-flight Read must not replace the newer successfully saved PM profile"
    );
    assert!(matches!(delivered.as_slice(), [OutboundEvent {
        target: DispatchTarget::Client(client),
        event: BackendEvent::AgentRoster { request_id: Some(request), roster }, ..
    }] if client == "read-client" && request == "before-profile-save"
        && roster.project_key == context.project_key.as_str()));
    assert_eq!(
        serde_json::to_value(&delivered[0].event).unwrap(),
        receipt_a
    );

    // Roster request/receipt rotations do not invalidate another unchanged PM read.
    let first = capture_read(&mut runtime, &context, "unchanged-first");
    let second = capture_read(&mut runtime, &context, "unchanged-second");
    for (completion, id) in [(first, "unchanged-first"), (second, "unchanged-second")] {
        let delivered = dispatch_read(&mut runtime, completion);
        assert!(delivered.iter().any(|event| matches!(&event.event,
            BackendEvent::PmStatus { profile_revision: Some(revision), .. }
            if revision == &revision_b)));
        assert!(delivered.iter().any(|event| matches!((&event.target, &event.event),
            (DispatchTarget::Client(client), BackendEvent::AgentRoster { request_id: Some(request), .. })
            if client == "read-client" && request == id)));
    }
    assert_eq!(
        save_profile(
            &mut runtime,
            &context,
            "restore-profile-a",
            revision_b,
            profile_a.settings.launch_profile_or_default()
        ),
        revision_a
    );
    let restored = capture_read(&mut runtime, &context, "restored-profile-a");
    let delivered = dispatch_read(&mut runtime, restored.clone());
    assert!(
        delivered.iter().any(|event| matches!(&event.event,
        BackendEvent::PmStatus { profile_revision: Some(revision), .. }
        if revision == &revision_a)),
        "a fresh Read accepts an actual A -> B -> A profile write"
    );
    // An unproven epoch must withhold only the auxiliary PM status.
    let mut unproven = restored.clone();
    let UserEvent::AgentRosterDispatchPrepared {
        pm_status_epoch, ..
    } = &mut unproven
    else {
        unreachable!()
    };
    *pm_status_epoch = None;
    let unproven = dispatch_read(&mut runtime, unproven);
    let missing_epoch_rejected = unproven
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::PmStatus { .. }));
    assert!(matches!(unproven.first(), Some(OutboundEvent {
        target: DispatchTarget::Client(client),
        event: BackendEvent::AgentRoster { request_id: Some(request), .. }, ..
    }) if client == "read-client" && request == "restored-profile-a"));
    assert_eq!(
        serde_json::to_value(&unproven[0].event).unwrap(),
        serde_json::to_value(&delivered[0].event).unwrap()
    );

    // A legacy tab alias is logically current and shares the canonical PM owner.
    let alias_id = "tab-alias";
    runtime.tabs.push(sample_project_tab(
        alias_id,
        "Alias",
        repo.clone(),
        ProjectKind::Git,
        &[],
    ));
    runtime.project_tab_incarnations.insert(
        alias_id.into(),
        runtime.project_tab_incarnations[&context.tab_id].clone(),
    );
    let alias = runtime.project_context(alias_id).unwrap();
    assert!(runtime.project_context_is_current(&alias));
    assert!(runtime.project_state(&alias).is_none());
    assert_eq!(
        runtime.project_state_for_tab(alias_id).unwrap().context,
        context
    );
    let alias_read = capture_read(&mut runtime, &alias, "valid-alias-read");
    let alias_delivered = dispatch_read(&mut runtime, alias_read);
    assert!(alias_delivered.iter().any(|event| matches!(&event.event,
        BackendEvent::PmStatus { profile_revision: Some(revision), .. } if revision == &revision_a)),
        "a current alias must retain its PM reload");
    let owner_read = capture_read(&mut runtime, &context, "owner-before-alias-save");
    let mut alias_profile_b = profile_a.settings.launch_profile_or_default();
    alias_profile_b.agent_id = if alias_profile_b.agent_id == "claude" {
        "codex"
    } else {
        "claude"
    }
    .into();
    let alias_revision_b = save_profile(
        &mut runtime,
        &alias,
        "alias-save-b",
        revision_a.clone(),
        alias_profile_b,
    );
    assert_ne!(alias_revision_b, revision_a);
    let owner_delivered = dispatch_read(&mut runtime, owner_read);
    let alias_save_invalidated = owner_delivered
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::PmStatus { .. }));
    assert!(matches!(owner_delivered.first(), Some(OutboundEvent {
        target: DispatchTarget::Client(client),
        event: BackendEvent::AgentRoster { request_id: Some(request), .. }, ..
    }) if client == "read-client" && request == "owner-before-alias-save"));
    let recovered = capture_read(&mut runtime, &alias, "alias-after-save");
    assert!(dispatch_read(&mut runtime, recovered).iter().any(|event| matches!(&event.event,
        BackendEvent::PmStatus { profile_revision: Some(revision), .. } if revision == &alias_revision_b)));

    // Recreating the owner resets its numeric epoch; an unchanged logical
    // alias must not mistake a predecessor owner's epoch zero for its successor.
    runtime.project_states = super::super::initial_project_states(&HashMap::from([(
        context.tab_id.clone(),
        runtime.project_tab_incarnations[&context.tab_id].clone(),
    )]));
    let previous_owner_read = capture_read(&mut runtime, &alias, "before-owner-recreated");
    assert_eq!(
        runtime
            .project_state_for_tab(alias_id)
            .unwrap()
            .pm_status_epoch
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    runtime
        .project_tab_incarnations
        .get_mut(&context.tab_id)
        .unwrap()
        .generation += 1;
    runtime.project_states = super::super::initial_project_states(&HashMap::from([(
        context.tab_id.clone(),
        runtime.project_tab_incarnations[&context.tab_id].clone(),
    )]));
    assert_eq!(
        runtime
            .project_state_for_tab(alias_id)
            .unwrap()
            .pm_status_epoch
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert!(runtime.project_context_is_current(&alias));
    let recreated_delivered = dispatch_read(&mut runtime, previous_owner_read);
    let owner_recreated_rejected = recreated_delivered
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::PmStatus { .. }));
    assert!(matches!(recreated_delivered.first(), Some(OutboundEvent {
        target: DispatchTarget::Client(client),
        event: BackendEvent::AgentRoster { request_id: Some(request), .. }, ..
    }) if client == "read-client" && request == "before-owner-recreated"));
    let fresh_alias = capture_read(&mut runtime, &alias, "alias-new-owner");
    assert!(
        dispatch_read(&mut runtime, fresh_alias)
            .iter()
            .any(|event| matches!(&event.event, BackendEvent::PmStatus { .. })),
        "a fresh alias Read recovers against the recreated owner"
    );
    assert!(missing_epoch_rejected && alias_save_invalidated && owner_recreated_rejected,
        "PM status requires proven owner freshness: missing epoch rejected={missing_epoch_rejected}, alias save invalidated old owner Read={alias_save_invalidated}, recreated owner rejected predecessor Read={owner_recreated_rejected}");
    let context = runtime.project_context(&context.tab_id).unwrap();
    let restored = capture_read(&mut runtime, &context, "current-owner-scope-fence");
    let UserEvent::AgentRosterDispatchPrepared {
        pm_status_epoch,
        events,
        ..
    } = restored
    else {
        unreachable!()
    };

    assert!(!gwt::scheduler_prefs_path_for_repo_path(&repo).exists());
    let mut foreign = context.clone();
    foreign.project_key = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
    assert!(!runtime.project_context_is_current(&foreign));
    assert!(runtime
        .agent_roster_dispatch_prepared_events(&foreign, pm_status_epoch.clone(), events.clone())
        .is_empty());
    runtime.project_tab_incarnations.remove(&context.tab_id);
    assert!(runtime
        .agent_roster_dispatch_prepared_events(&context, pm_status_epoch, events)
        .is_empty());
    assert!(
        !runtime.project_context_is_current(&context),
        "the prepared roster dispatch guard drops this completion after project retirement"
    );
}

#[test]
fn pm_repair_rejects_a_request_for_another_project_before_store_access() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let before = fs::read(&path).ok();
    for request in [
        serde_json::json!({"kind":"get_pm_repair","project_key":"another"}),
        serde_json::json!({"kind":"repair_pm_registration","project_key":"another","revision":"1","session_id":null}),
    ] {
        let events = runtime
            .handle_frontend_event("client-1".into(), serde_json::from_value(request).unwrap());
        assert!(events.iter().any(|out| {
            let event = serde_json::to_value(&out.event).unwrap();
            event["kind"] == "pm_repair" && event["saved"] == false && event["error"].is_string()
        }));
    }
    assert_eq!(before, fs::read(path).ok());
}

#[test]
fn pm_request_task_browser_update_accepts_selected_key_without_exposing_id() {
    use sha2::{Digest, Sha256};
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = completed_pm_request_task_fixture(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Stopped,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let key = format!("{:x}", Sha256::digest(b"synthetic-task"));
    let ambiguous = pm_request_task_browser_reply(
        &mut runtime,
        &context,
        &tasks,
        &recorded,
        "browser-a",
        serde_json::json!({"kind":"update_pm_request_task", "id":"tab-1::agent-1", "request_id":9,
            "task_key": key, "request": { "operation_id":"ambiguous-update", "expected_revision":3,
                "reason":"Correct the title", "task": {"id":"synthetic-task", "title":"Wrong", "purpose":"Purpose",
                    "completion_conditions":["Outcome"], "issue_numbers":[], "goal_ids":[], "assignee":null} }}),
    );
    assert_eq!(ambiguous["code"], "invalid_request");
    assert_eq!(store.read().unwrap().unwrap().revision, 3);
    let result = pm_request_task_browser_reply(
        &mut runtime,
        &context,
        &tasks,
        &recorded,
        "browser-a",
        serde_json::json!({"kind":"update_pm_request_task", "id":"tab-1::agent-1", "request_id":1,
            "task_key": key, "request": { "operation_id":"fixture-update", "expected_revision":3,
                "reason":"Correct the title", "task": {"id":"", "title":"Corrected", "purpose":"Exercise only the browser adapter",
                    "completion_conditions":["Synthetic fixture outcome"], "issue_numbers":[], "goal_ids":[], "assignee":null} }}),
    );
    assert_eq!(result["state"], "ready");
    assert_eq!(result["receipt"]["actor"]["kind"], "user");
    assert_eq!(
        store.read().unwrap().unwrap().tasks["synthetic-task"]
            .draft
            .title,
        "Corrected"
    );
}

#[test]
fn issue_8530_restart_replies_to_stale_context_and_preserves_foreign_session() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let mut stale = runtime.test_context();
    stale.generation += 1;
    let refused =
        |events: Vec<OutboundEvent>, reason: &str| {
            let delivered = events.iter().any(|out| matches!((&out.target, &out.event),
            (DispatchTarget::Client(client), BackendEvent::PmRestartRejected { message, .. })
                if client == "client-1" && message.contains(reason)
        ));
            assert!(delivered, "missing restart refusal: {reason}");
        };
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    let mut foreign = gwt_agent::Session::new(&worktree, "gwt/pm", gwt_agent::AgentId::ClaudeCode);
    foreign.repo_hash = Some("aaaaaaaaaaaaaaaa".into());
    foreign.save(&runtime.sessions_dir).unwrap();
    let registration = pm_registration_fixture(&foreign.id, &worktree);
    gwt::pm_registry::try_register_pm(&path, registration.clone(), |_| false).unwrap();
    for new_conversation in [false, true] {
        let events = runtime.handle_frontend_event(
            "client-1".into(),
            FrontendEvent::RestartPmAgent { new_conversation },
        );
        assert_eq!(
            gwt::pm_registry::load_pm_prefs(&path)
                .unwrap()
                .registration
                .as_ref(),
            Some(&registration)
        );
        refused(events, "Choose the conversation again");
    }
    // A failed read is not an empty registration and must not start a new PM.
    fs::write(&path, b"{").unwrap();
    refused(
        runtime.handle_frontend_event(
            "client-1".into(),
            FrontendEvent::RestartPmAgent {
                new_conversation: true,
            },
        ),
        "Cannot read PM settings",
    );
    assert_eq!(fs::read(&path).unwrap(), b"{");
    refused(
        runtime.handle_frontend_event_for_project(
            &stale,
            "client-1".into(),
            FrontendEvent::RestartPmAgent {
                new_conversation: false,
            },
        ),
        "project",
    );
}

#[test]
fn issue_8530_automatic_restore_never_resumes_a_foreign_pm() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let other = temp.path().join("other/repo");
    init_git_clone_with_origin(&other);
    let mut session = gwt_agent::Session::new(&other, "work", gwt_agent::AgentId::ClaudeCode);
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.restore_window_on_startup = true;
    session.save(&runtime.sessions_dir).unwrap();
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(&path, pm_registration_fixture(&session.id, &other), |_| {
        false
    })
    .unwrap();
    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);
    assert!(runtime
        .tab("tab-1")
        .unwrap()
        .workspace
        .persisted()
        .windows
        .is_empty());
    let prefs = gwt::pm_registry::load_pm_prefs(&path).unwrap();
    assert!(prefs.start_block.unwrap().reason.contains("worktree_path"));
    assert_eq!(prefs.registration.unwrap().session_id, session.id);
}

#[test]
fn issue_8530_foreign_live_window_is_not_this_projects_pm() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let other = temp.path().join("other/repo");
    init_git_clone_with_origin(&other);
    let tabs = vec![
        sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]),
        sample_project_tab_with_window_at(
            "tab-2",
            "agent-1",
            other,
            WindowPreset::Agent,
            WindowProcessStatus::Running,
        ),
    ];
    let mut runtime = sample_runtime(temp.path(), tabs, Some("tab-1"));
    let window = "tab-2::agent-1";
    let mut active = sample_active_agent_session("tab-2", window);
    active.session_id = "foreign-pm".into();
    runtime.active_agent_sessions.insert(window.into(), active);
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let registration = pm_registration_fixture(
        "foreign-pm",
        &gwt::pm_registry::pm_worktree_path_for_repo_path(&repo),
    );
    gwt::pm_registry::try_register_pm(&path, registration.clone(), |_| false).unwrap();
    let context = runtime.project_context("tab-1").unwrap();
    assert!(runtime
        .pm_status_read_capture(&context)
        .unwrap()
        .1
        .is_none());
    assert!(matches!(
        runtime.pm_status_event(&context),
        BackendEvent::PmStatus {
            is_running: false,
            is_starting: false,
            ..
        }
    ));
    runtime.restart_pm_agent_events(&context, &"client-1".into(), true);
    assert_eq!(
        runtime.live_pm_window_id("foreign-pm").as_deref(),
        Some(window)
    );
    assert_eq!(
        gwt::pm_registry::load_pm_prefs(&path).unwrap().registration,
        Some(registration)
    );
}

/// issue-window-sole-work-surface FR-082, frontend-shared-state-model FR-011:
/// the PM is no work of its own, and counts among the agents only while
/// something is wrong with it.
#[test]
fn the_pm_is_no_work_and_no_running_agent() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    let mut tab = sample_project_tab_with_window_at(
        "tab-1",
        "pm",
        root.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut persisted = tab.workspace.persisted().clone();
    persisted.windows[0].session_id = Some("pm-session".into());
    let mut task = persisted.windows[0].clone();
    task.id = "task".into();
    task.session_id = Some("task-session".into());
    persisted.windows.push(task);
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_sessions
        .insert(root.clone(), "pm-session".into());
    let pm_worktree = gwt_core::paths::gwt_project_dir(&context.project_key).join("pm/worktree");
    for (id, worktree) in [("pm", pm_worktree), ("task", root.join("work"))] {
        let window_id = combined_window_id("tab-1", id);
        runtime.register_window("tab-1", id);
        runtime.set_window_status("tab-1", id, WindowProcessStatus::Running);
        runtime
            .window_hook_states
            .insert(window_id.clone(), WindowProcessStatus::Running);
        let mut session = sample_active_agent_session("tab-1", &window_id);
        session.session_id = format!("{id}-session");
        session.worktree_path = worktree;
        if id == "task" {
            insert_test_pane_runtime(&mut runtime, &window_id);
            runtime.runtimes.get_mut(&window_id).unwrap().status = WindowProcessStatus::Running;
        }
        runtime.active_agent_sessions.insert(window_id, session);
    }

    let works = |runtime: &AppRuntime| {
        let tab = runtime.tab("tab-1").unwrap();
        let view = runtime.in_memory_active_work_projection_for_tab("tab-1", tab);
        assert_eq!(view.active_work_count, view.active_works.len());
        view.active_works
            .into_iter()
            .map(|work| work.active_agents)
            .collect::<Vec<_>>()
    };
    let counts = |runtime: &mut AppRuntime| {
        runtime.refresh_project_aggregates();
        let project = runtime
            .tray_snapshot_after_aggregate_refresh()
            .projects
            .remove(0);
        (project.running_count, project.error_count)
    };
    assert_eq!(works(&runtime), [1], "the task alone");
    assert_eq!(counts(&mut runtime), (1, 0), "the task alone");

    runtime
        .window_hook_states
        .remove(&combined_window_id("tab-1", "pm"));
    runtime.set_window_status("tab-1", "pm", WindowProcessStatus::Error);
    assert_eq!(
        counts(&mut runtime),
        (1, 1),
        "a PM that failed needs someone"
    );

    runtime
        .active_agent_sessions
        .remove(&combined_window_id("tab-1", "task"));
    assert!(works(&runtime).is_empty(), "a PM alone is no work");
}
