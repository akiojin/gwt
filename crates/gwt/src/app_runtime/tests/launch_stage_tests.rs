//! SPEC #3170 AC-111, AC-112: a screen that opens during a launch knows how
//! far it has come, and a launch that failed keeps its reason.

use super::*;
use gwt::launch_stage::{LaunchStage, WindowLaunchView};

fn launches(runtime: &AppRuntime) -> Vec<WindowLaunchView> {
    runtime
        .workspace_view_for_tab(runtime.tab("tab-1").expect("fixture tab"))
        .launches
}

fn stopped_shell(temp: &Path) -> (AppRuntime, BlockingTestTaskQueue, String) {
    let repo = temp.join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "shell-1",
        repo,
        WindowPreset::Shell,
        WindowProcessStatus::Stopped,
    );
    let mut runtime = sample_runtime(temp, vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "shell-1");
    runtime.register_window("tab-1", "shell-1");
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    (runtime, tasks, window_id)
}

#[test]
fn a_launch_reports_its_stage_until_its_process_runs() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, tasks, window_id) = stopped_shell(temp.path());
    let owner = project_owner_fixture(&mut runtime, &window_id);
    let identity = owner.client().identity().cloned().expect("owner identity");
    let context = runtime.test_context();
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = Some(identity.clone());
    assert!(launches(&runtime).is_empty());

    runtime.restart_window_events("client-1", &window_id);
    let queued = launches(&runtime);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].window_id, window_id);
    assert_eq!(queued[0].stage, LaunchStage::Queued);
    assert!(queued[0].started_at_ms > 0);

    let (owner_pane_id, operation_id) = {
        let pending = &runtime.pending_launch_completions[&window_id];
        (pending.owner_pane_id.clone(), pending.operation_id.clone())
    };
    let report = |runtime: &mut AppRuntime, stage: Option<LaunchStage>| {
        let events = runtime.handle_project_owner_event(
            &context,
            1,
            &identity,
            gwt::project_runtime::events::OwnerEvent::LaunchProgress {
                operation_id: operation_id.clone(),
                id: owner_pane_id.clone(),
                incarnation: 1,
                message: stage.map_or("A note.", LaunchStage::message).into(),
                stage,
            },
        );
        assert_eq!(events.len(), 1);
        serde_json::to_value(&events[0].event).unwrap()
    };
    let progress = report(&mut runtime, Some(LaunchStage::Configuration));
    assert_eq!(progress["kind"], "launch_progress");
    assert_eq!(progress["id"], window_id);
    assert_eq!(progress["stage"], "configuration");
    assert!(progress["stage_started_at_ms"].as_u64().is_some());
    // A note belongs to no stage, and a late report does not turn it back.
    assert!(report(&mut runtime, None).get("stage").is_none());
    report(&mut runtime, Some(LaunchStage::Worktree));
    let current = launches(&runtime);
    assert_eq!(current[0].stage, LaunchStage::Configuration);
    assert_eq!(current[0].started_at_ms, queued[0].started_at_ms);

    drain_owner_launch_fixtures(&mut runtime, &tasks);
    assert!(runtime.runtimes.contains_key(&window_id));
    assert!(launches(&runtime).is_empty());
    close_test_owner_runtime(&mut runtime, &window_id);
}

#[test]
fn a_launch_that_failed_keeps_its_stage_and_reason_until_the_next_try() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _tasks, window_id) = stopped_shell(temp.path());
    runtime.restart_window_events("client-1", &window_id);
    let failure = {
        let pending = &runtime.pending_launch_completions[&window_id];
        super::super::RemoteOwnerLaunchComplete {
            context: runtime.test_context(),
            window_id: window_id.clone(),
            generation: pending.generation,
            owner_pane_id: pending.owner_pane_id.clone(),
            operation_id: pending.operation_id.clone(),
            client_cell: pending.client_cell.clone(),
            cancel_ack: Arc::new(tokio::sync::Mutex::new(
                super::super::RemoteLaunchCancellation::acknowledged_for_test(),
            )),
            restore_refusal: None,
            restore_feedback: None,
            result: Err("the shell is not installed".into()),
        }
    };
    runtime.handle_remote_owner_launch_complete(failure);
    let failed = launches(&runtime);
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0]
            .failure
            .as_deref()
            .is_some_and(|reason| reason.contains("the shell is not installed")),
        "{failed:?}"
    );

    runtime.restart_window_events("client-1", &window_id);
    let again = launches(&runtime);
    assert_eq!(again[0].stage, LaunchStage::Queued);
    assert_eq!(again[0].failure, None, "a new try has no reason yet");
}
