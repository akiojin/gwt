use super::*;

/// The scan that finds merged branches and PR titles runs at project open. A
/// hook reports what an agent did, and must not take those results away.
#[test]
fn hook_keeps_what_the_background_scans_found() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let identity = runtime.runtimes[&id].owner_identity.clone();
    let root = context.project_root.clone();
    let marks = HashMap::from([("work/done".to_string(), "found by the scan".to_string())]);
    let branches = HashSet::from(["work/done".to_string()]);
    runtime
        .work_cleanup_ready_branches
        .insert(root.clone(), marks.clone());
    runtime.work_pr_titles.insert(root.clone(), marks.clone());
    runtime
        .work_tip_subjects
        .insert(root.clone(), marks.clone());
    runtime
        .work_dirty_branches
        .insert(root.clone(), HashSet::new());
    runtime
        .work_live_process_branches
        .insert(root.clone(), HashSet::new());
    runtime
        .local_worktree_branches
        .borrow_mut()
        .insert(root.clone(), branches.clone());

    runtime.handle_project_owner_event(
        &context,
        1,
        &identity,
        gwt::project_runtime::events::OwnerEvent::Hook {
            event: gwt::RuntimeHookEvent {
                kind: gwt::RuntimeHookEventKind::RuntimeState,
                source_event: Some("PostToolUse".to_string()),
                gwt_session_id: None,
                continuation_readiness_nonce: None,
                native_prompt_id: None,
                turn_failure: None,
                agent_session_id: None,
                project_root: Some(root.display().to_string()),
                branch: None,
                status: Some("running".to_string()),
                tool_name: Some("Read".to_string()),
                message: None,
                occurred_at: "2026-12-25T00:00:00Z".to_string(),
            },
        },
    );
    runtime.handle_project_owner_event(
        &context,
        1,
        &identity,
        gwt::project_runtime::events::OwnerEvent::Invalidated,
    );

    assert_eq!(runtime.work_cleanup_ready_branches.get(&root), Some(&marks));
    assert_eq!(runtime.work_pr_titles.get(&root), Some(&marks));
    assert_eq!(runtime.work_tip_subjects.get(&root), Some(&marks));
    assert!(
        runtime.work_dirty_branches.contains_key(&root),
        "an unknown dirty state hides every merged and cleanup mark"
    );
    assert!(runtime.work_live_process_branches.contains_key(&root));
    assert_eq!(
        runtime.local_worktree_branches.borrow().get(&root),
        Some(&branches)
    );
}

/// An agent that starts work makes the last answer about its branch old.
#[test]
fn agent_start_renews_an_earlier_branch_scan() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let context = runtime.test_context();
    let identity = gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: std::process::id(),
        host_started_at: gwt::process::host_process_start_time(std::process::id()).unwrap(),
        host_instance_id: "fixture-owner".into(),
    };
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = Some(identity.clone());
    runtime
        .work_merge_status_cache
        .borrow_mut()
        .entry(repo.clone())
        .or_default();

    runtime.handle_project_owner_event(
        &context,
        1,
        &identity,
        gwt::project_runtime::events::OwnerEvent::AgentStarted {
            id: "pane".to_string(),
            incarnation: 1,
            session_id: "session".to_string(),
            awaiting_readiness: false,
        },
    );

    wait_for_recorded_event("renewed branch scan", &events, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::WorkMergeStatus { project_root, .. } if project_root == &repo
            )
        })
    });
    // What other computers wrote is taken in as well (work-session-continuation
    // FR-387), without another model call for the summaries.
    wait_for_recorded_event("shared work records", &events, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::WorkEventsIngested { project_root, .. } if project_root == &repo
            )
        })
    });
    assert!(runtime.work_ai_summaries_due.borrow().is_empty());
}

/// A failure the scheduler could not store is offered again later. It must
/// still say which kind of launch failed: a failed resume is not an attempt.
#[test]
fn unsettled_resume_failure_is_kept_as_a_resume() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.scheduler_launch_failed_result_events_with_delivery(
        Some(&repo),
        42,
        "resume failed",
        Some("launch:42"),
        gwt_agent::SessionMode::Resume,
        Err(
            gwt::runtime_daemon_events::SchedulerControlPublishError::Busy(
                "scheduler is busy".to_string(),
            ),
        ),
    );

    assert!(!events.is_empty(), "the unsettled failure stays visible");
    assert!(matches!(
        runtime.scheduler_launch_deliveries.get("launch:42"),
        Some(super::super::SchedulerLaunchDeliveryState::LaunchFailed {
            session_mode: gwt_agent::SessionMode::Resume,
            ..
        })
    ));
}

#[test]
fn stop_answers_for_a_window_nothing_runs_behind() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "shell-1",
        repo,
        WindowPreset::Shell,
        WindowProcessStatus::Error,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "shell-1");
    runtime.register_window("tab-1", "shell-1");

    let events = runtime.stop_window_events(&window_id);

    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::WindowState { window_id: id, state, .. }
            if id == &window_id && *state == WindowProcessStatus::Error
    )));
}

#[test]
fn pasted_image_that_arrived_short_is_refused() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let store = AttachmentUploadStore::new(temp.path().join("uploads"));
    for (declared, accepted) in [(9, false), (4, true)] {
        let (upload_id, path) = store.allocate_path();
        store
            .insert(
                upload_id.clone(),
                crate::attachment_upload::UploadedAttachment {
                    path,
                    filename: "shot.png".to_string(),
                    mime_type: Some("image/png".to_string()),
                    size: 4,
                },
            )
            .expect("store upload");
        let result = super::super::attachments::prepare_uploaded_image_paste_file(
            temp.path(),
            &store,
            &upload_id,
            "image/png",
            None,
            declared,
            "token",
        );
        assert_eq!(result.is_ok(), accepted, "{result:?}");
        if !accepted {
            assert!(matches!(
                result,
                Err(super::super::attachments::ImagePasteError::SizeMismatch {
                    declared: 9,
                    actual: 4
                })
            ));
        }
    }
}

/// The launch answered after the project owner was replaced. Nothing else ever
/// names that launch, so the window must not stay in Starting.
#[test]
fn launch_answer_from_a_replaced_owner_ends_the_starting_window() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let _custom = ScopedEnvOverride::unset(gwt_agent::DISABLE_GLOBAL_CUSTOM_AGENTS_ENV);
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let base = git_stdout(&repo, &["branch", "--show-current"]);
    let worktree = temp.path().join("resumed-worktree");
    gwt_git::WorktreeManager::new(&repo)
        .create_from_base(&base, "work/replaced-owner", &worktree)
        .unwrap();
    let custom = pane_control_tests::control_custom_agent();
    persist_owner_fixture_agent(custom.command, custom.default_args);
    let mut source = gwt_agent::Session::new(
        &worktree,
        "work/replaced-owner",
        gwt_agent::AgentId::Custom("fixture".into()),
    );
    source.project_state_root = Some(repo.clone());
    source.agent_session_id = Some("fixture-native-conversation".into());
    source.status = gwt_agent::AgentStatus::Stopped;
    source.restore_window_on_startup = true;
    source.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
    let mut tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Starting,
    );
    tab.workspace
        .set_session_id("agent-1", Some(source.id.clone()));
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let window_id = combined_window_id("tab-1", "agent-1");
    let context = runtime.test_context();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .project_owner_identity = Some(gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: std::process::id(),
        host_started_at: gwt::process::host_process_start_time(std::process::id()).unwrap(),
        host_instance_id: "newer-owner".into(),
    });

    let (_executor, _owner, events, error, _) = drive_owner_restore_fixture(
        &mut runtime,
        &window_id,
        source,
        gwt_agent::SessionLaunchOrigin::UserRestart,
    );

    assert!(error.is_none(), "the launch itself succeeded: {error:?}");
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Error)
    );
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::TerminalStatus { id, status: WindowProcessStatus::Error, detail: Some(detail), .. }
            if id == &window_id && detail.contains("Start the window again")
    )));
    assert!(
        runtime.tabs[0]
            .workspace
            .window("agent-1")
            .unwrap()
            .session_id
            .is_some(),
        "the session id lets the inventory give the pane back"
    );
}

fn monitor_with_claim_to_settle(
    prefs_path: &Path,
) -> (gwt::SchedulerState, gwt::PendingSchedulerEffect) {
    let mut effect = gwt::PendingSchedulerEffect::prepared(
        "release:claim:99:7",
        7,
        gwt::SchedulerEffectPayload::ReleaseClaim {
            issue_number: 99,
            claim_id: "claim-99".to_string(),
            owner: "host/session".to_string(),
        },
    );
    effect.state = gwt::SchedulerEffectState::Attempting;
    effect.attempt = 1;
    let prefs = gwt::SchedulerPrefs {
        enabled: true,
        effect_authority_epoch: 7,
        pending_effects: vec![effect.clone()],
        ..Default::default()
    };
    gwt::save_scheduler_prefs(prefs_path, &prefs).expect("seed prefs");
    (
        test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs),
        effect,
    )
}

/// Only a refused sign-in may ask the person to sign in.
#[test]
fn claim_failure_asks_to_sign_in_only_when_github_refused_the_sign_in() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let prefs_path = temp.path().join("issue-monitor.json");
    let now = "2026-12-25T00:00:00Z";
    for (error, state, says) in [
        (
            gwt_github::client::ApiError::Unauthorized,
            "auth_required",
            "gh auth login",
        ),
        (
            gwt_github::client::ApiError::Network("host is down".to_string()),
            "error",
            "host is down",
        ),
    ] {
        let (mut monitor, effect) = monitor_with_claim_to_settle(&prefs_path);
        super::super::commit_local_scheduler_effect_result(
            &prefs_path,
            &mut monitor,
            effect,
            super::super::LocalSchedulerEffectOutcome::Release(Err(
                gwt_github::client::OwnerMutationError::PreSubmit(error),
            )),
            now,
        )
        .expect("commit result");
        let status = monitor.status_view_at(now);
        assert_eq!(status.state, state);
        assert!(
            status
                .last_error
                .as_deref()
                .unwrap_or_default()
                .contains(says),
            "{:?}",
            status.last_error
        );
    }

    // The settings file cannot be read: nothing here is about GitHub.
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::NonRepo, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (mut monitor, _) = monitor_with_claim_to_settle(&prefs_path);
    fs::remove_file(&prefs_path).expect("remove prefs");
    fs::create_dir(&prefs_path).expect("block prefs");
    runtime.drive_local_scheduler_claim_effects(
        &prefs_path,
        "example",
        "repo",
        &repo,
        &mut monitor,
    );
    let status = monitor.status_view_at(now);
    assert_eq!(status.state, "error", "{:?}", status.last_error);
}

/// Issue #8631: an agent sends two hooks for every tool it uses. Only the ones
/// that say something new make the project list and the tray look again at once.
#[test]
fn a_tool_of_a_running_agent_is_told_from_a_change() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let identity = runtime.runtimes[&id].owner_identity.clone();
    let mut session = sample_active_agent_session("tab-1", &id);
    session.session_id = "agent".into();
    runtime.active_agent_sessions.insert(id.clone(), session);
    let hook = |source: &str, status: &str, session: &str| UserEvent::ProjectCompletion {
        context: context.clone(),
        event: Box::new(UserEvent::ProjectOwnerEvent {
            context: context.clone(),
            connection_id: 1,
            identity: identity.clone(),
            event: gwt::project_runtime::events::OwnerEvent::Hook {
                event: gwt::RuntimeHookEvent {
                    kind: gwt::RuntimeHookEventKind::RuntimeState,
                    source_event: Some(source.to_string()),
                    gwt_session_id: Some(session.to_string()),
                    continuation_readiness_nonce: None,
                    native_prompt_id: None,
                    turn_failure: None,
                    agent_session_id: None,
                    project_root: None,
                    branch: None,
                    status: Some(status.to_string()),
                    tool_name: None,
                    message: None,
                    occurred_at: "2026-12-28T00:00:00Z".to_string(),
                },
            },
        }),
    };
    // The owner passes on what it does not turn into a status itself.
    let forwarded = |source: &str| {
        let UserEvent::ProjectCompletion { mut event, .. } = hook(source, "Running", "agent")
        else {
            unreachable!()
        };
        if let UserEvent::ProjectOwnerEvent {
            event: gwt::project_runtime::events::OwnerEvent::Hook { event },
            ..
        } = event.as_mut()
        {
            event.kind = gwt::RuntimeHookEventKind::Forward;
        }
        *event
    };
    let tool = hook("PreToolUse", "Running", "agent");
    let mut show = |hooks: Option<WindowProcessStatus>, pane: WindowProcessStatus| {
        match hooks {
            Some(state) => runtime.window_hook_states.insert(id.clone(), state),
            None => runtime.window_hook_states.remove(&id),
        };
        runtime.runtimes.get_mut(&id).unwrap().status = pane;
        runtime.already_shown_as_running(&tool)
    };
    let running = WindowProcessStatus::Running;
    assert!(!show(None, running), "the first hook");
    assert!(
        !show(Some(WindowProcessStatus::Idle), running),
        "a new turn"
    );
    assert!(
        !show(Some(running), WindowProcessStatus::Waiting),
        "an answered question"
    );
    assert!(show(Some(running), running));
    for (event, quiet) in [
        (hook("PostToolUse", "Running", "agent"), true),
        (hook("PostToolUse", "Waiting", "agent"), false),
        (hook("UserPromptSubmit", "Running", "agent"), false),
        (hook("Stop", "Idle", "agent"), false),
        (hook("PreToolUse", "Running", "another"), false),
        (UserEvent::StartupReady, false),
        (forwarded("PostToolUse"), true),
        (forwarded("Stop"), false),
    ] {
        assert_eq!(runtime.already_shown_as_running(&event), quiet, "{event:?}");
    }
}
