#[test]
fn project_wizards_keep_independent_open_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let root_a = temp.path().join("a");
    let root_b = temp.path().join("b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    let mut runtime = sample_runtime(
        temp.path(),
        vec![
            sample_project_tab("tab-a", "A", root_a.clone(), ProjectKind::Git, &[]),
            sample_project_tab("tab-b", "B", root_b.clone(), ProjectKind::Git, &[]),
        ],
        Some("tab-a"),
    );
    runtime
        .open_launch_wizard_for_branch("tab-a", &root_a, "feature/a", None, None)
        .unwrap();
    let context_a = runtime.project_context("tab-a").unwrap();
    let first = runtime.launch_wizard_state_outbound(&context_a);
    let wizard_a_id = runtime
        .launch_wizard_for(&context_a)
        .unwrap()
        .wizard_id
        .clone();
    runtime
        .open_launch_wizard_for_branch("tab-b", &root_b, "feature/b", None, None)
        .unwrap();
    let context_b = runtime.project_context("tab-b").unwrap();
    let wizard_b_id = runtime
        .launch_wizard_for(&context_b)
        .unwrap()
        .wizard_id
        .clone();
    let restored = runtime.launch_wizard_state_outbound(&context_a);
    match (first.event, restored.event) {
        (
            BackendEvent::LaunchWizardState {
                wizard: Some(first),
            },
            BackendEvent::LaunchWizardState {
                wizard: Some(restored),
            },
        ) => {
            assert_eq!(first.branch_name, restored.branch_name);
        }
        _ => panic!("project A must retain its own wizard while B is opened"),
    }
    runtime.handle_launch_wizard_action_for_client(
        &context_a,
        None,
        gwt::LaunchWizardAction::Cancel,
    );
    assert!(runtime.launch_wizard_for(&context_a).is_none());
    assert_eq!(
        runtime.launch_wizard_for(&context_b).unwrap().wizard_id,
        wizard_b_id
    );
    assert!(runtime
        .handle_launch_wizard_runtime_resolved(wizard_a_id, Err("late A response".into()))
        .is_empty());
    assert!(runtime
        .launch_wizard_for(&context_b)
        .unwrap()
        .wizard
        .hydration_error
        .is_none());
}

/// Issue #7771 and work-slots FR-002: a new launch on an Issue offers gwt's
/// own choice and the project's tools, and takes a free place by itself.
#[test]
fn an_issue_launch_offers_the_tools_and_takes_a_free_place() {
    let temp = tempfile::tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let mut runtime = sample_runtime(
        temp.path(),
        vec![sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[],
        )],
        Some("tab-1"),
    );
    let sessions = runtime.sessions_dir.clone();
    // Reading the places makes the project's first one.
    let place = gwt::agent_names::read_project_roster(&repo, &sessions)
        .unwrap()
        .members[0]
        .agent_member_id
        .clone();
    // The fixture machine has Codex only.
    configure_owner_fixture_tools(&repo, &["codex"]);
    gwt::try_mutate_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), |prefs| {
        prefs.execution_environments = ["claude", "codex"]
            .map(|tool| gwt::ProjectExecutionEnvironment {
                environment_id: tool.into(),
                tool: tool.into(),
                ..Default::default()
            })
            .into();
        Ok(())
    })
    .unwrap();
    let context = runtime.project_context("tab-1").unwrap();
    let view = |runtime: &AppRuntime| match runtime.launch_wizard_state_outbound(&context).event {
        BackendEvent::LaunchWizardState { wizard: Some(view) } => view,
        _ => panic!("the wizard is open"),
    };

    runtime
        .open_launch_wizard_for_branch("tab-1", &repo, "feature/demo", None, None)
        .unwrap();
    assert!(
        view(&runtime).issue_plan.is_none(),
        "a launch without an Issue keeps the settings form"
    );

    runtime
        .open_launch_wizard_for_branch("tab-1", &repo, "feature/demo", Some(42), None)
        .unwrap();
    let plan = view(&runtime)
        .issue_plan
        .expect("an Issue launch is planned");
    assert_eq!(plan.issue_number, 42);
    assert_eq!(plan.stage, None, "the start method is chosen first");
    assert_eq!(
        plan.tools
            .iter()
            .map(|tool| (tool.tool.as_deref(), tool.available, tool.selected))
            .collect::<Vec<_>>(),
        vec![
            (None, true, true),
            (Some("claude"), false, false),
            (Some("codex"), true, false),
        ]
    );
    assert_eq!(
        plan.tools[1].status,
        "Claude Code is not installed on this computer."
    );

    runtime.handle_launch_wizard_action(
        &context,
        gwt::LaunchWizardAction::UseStartMethod {
            method: gwt::LaunchWizardStartMethodKind::ConfigureAndStart,
        },
    );
    let planned = view(&runtime);
    assert_eq!(
        planned.issue_plan.and_then(|plan| plan.stage).as_deref(),
        Some("tool")
    );
    // The Issue decides the reasoning, whatever is saved with the agent
    // (Issue #9052).
    assert_eq!(planned.selected_agent_id, "codex");
    assert_eq!(planned.selected_reasoning, "medium");
    let taken = |runtime: &AppRuntime| {
        runtime
            .launch_wizard_for(&context)
            .unwrap()
            .wizard
            .issue_plan_place()
            .map(str::to_string)
    };
    assert_eq!(taken(&runtime), Some(place.clone()));

    // A tool that cannot start is refused with its reason.
    runtime.handle_launch_wizard_action(
        &context,
        gwt::LaunchWizardAction::SetIssueTool {
            tool: Some("claude".into()),
        },
    );
    assert_eq!(
        view(&runtime).error.as_deref(),
        Some("Claude Code is not installed on this computer.")
    );
    assert_eq!(taken(&runtime), Some(place.clone()));

    // Stage 1 → 2 finds where the session can run, then 2 → 3 confirms.
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        panic!("the fixture records its events");
    };
    let recorded = recorded.clone();
    resolve_launch_wizard_runtime_confirmation(&mut runtime, &recorded, "issue plan runtime");
    let planned = view(&runtime);
    assert_eq!(
        planned.issue_plan.and_then(|plan| plan.stage).as_deref(),
        Some("plan")
    );
    assert_eq!(planned.primary_action_label, "Continue to confirm");
    runtime.handle_launch_wizard_action(&context, gwt::LaunchWizardAction::Submit);
    let confirm = view(&runtime);
    assert!(confirm.show_confirm);
    assert_eq!(confirm.primary_action_label, "Start");
    assert_eq!(
        confirm.launch_summary[..2]
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>(),
        ["Issue", "Branch"]
    );
    assert_eq!(taken(&runtime), Some(place.clone()));
}

/// launch-wizard FR-193, AC-128: "Launch now" does not wait here for a free
/// place, and leaves which one to gwt. Every other start by hand says why not.
#[test]
fn launch_now_starts_while_every_place_is_taken() {
    let temp = tempfile::tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let mut runtime = sample_runtime(
        temp.path(),
        vec![sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[],
        )],
        Some("tab-1"),
    );
    gwt::agent_names::read_project_roster(&repo, &runtime.sessions_dir.clone()).unwrap();
    configure_owner_fixture_tools(&repo, &["codex"]);
    gwt::try_mutate_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), |prefs| {
        prefs.execution_environments = vec![gwt::ProjectExecutionEnvironment {
            environment_id: "codex".into(),
            tool: "codex".into(),
            ..Default::default()
        }];
        let project_key = prefs.agent_registry_project_key.clone();
        for member in &mut prefs.agent_roster.as_mut().unwrap().members {
            member.assignment = Some(gwt::agent_names::AgentMemberAssignment {
                role: Default::default(),
                pm_profile_revision: None,
                project_key: project_key.clone(),
                reservation_id: "taken".into(),
                session_id: None,
                issue_number: Some(7),
                spec_number: None,
                delivery_id: None,
                host_id: gwt::process::current_hostname(),
                host_pid: std::process::id(),
                host_started_at: None,
                scope: None,
                restore: None,
                succeeded_sessions: Vec::new(),
            });
        }
        Ok(())
    })
    .unwrap();
    let context = runtime.project_context("tab-1").unwrap();
    for from_queue in [false, true] {
        for tool in [None, Some("codex".to_string())] {
            let events = runtime.handle_frontend_event(
                "client-1".into(),
                FrontendEvent::StartByHand {
                    ask: gwt::start_by_hand::StartByHandAsk {
                        target: gwt::start_by_hand::StartByHandTarget::Task,
                        issue_number: Some(42),
                        request: String::new(),
                        tool,
                        branch: None,
                        docker: false,
                        from_queue,
                    },
                },
            );
            if !from_queue {
                assert!(
                    matches!(&events[..], [OutboundEvent { event: BackendEvent::LaunchWizardOpenError { message, .. }, .. }]
                        if message == gwt::agent_names::NO_FREE_PLACE),
                    "{events:?}"
                );
                assert!(runtime.launch_wizard_for(&context).is_none());
                continue;
            }
            let opened = runtime
                .take_launch_wizard(&context)
                .unwrap_or_else(|| panic!("it starts: {events:?}"));
            assert_eq!(opened.wizard.error, None);
            assert_eq!(opened.scheduler_launch_issue_number, Some(42));
            assert_eq!(opened.wizard.issue_plan_place(), None, "gwt gives one");
            assert_eq!(opened.wizard.agent_id, "codex");
        }
    }
}

/// Issue #4777 AC-PERM6, runtime-environment-model FR-019: what an execution
/// environment saved reaches a launch that assigns an agent to an Issue, and
/// not Launch Agent without an Issue. Permissions are fixed in Launch Agent, so
/// what was saved for them changes neither.
#[test]
fn an_environments_saved_options_reach_an_assigned_issue_launch_only() {
    let temp = tempfile::tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let mut runtime = sample_runtime(
        temp.path(),
        vec![sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[],
        )],
        Some("tab-1"),
    );
    // Reading the roster registers the project's first agent.
    gwt::agent_names::read_project_roster(&repo, &runtime.sessions_dir.clone()).unwrap();
    configure_owner_fixture_tools(&repo, &["codex"]);
    gwt::execution_environments::mutate(|store| {
        store.register_account("codex");
        store.environments[0].runtime = gwt::execution_environments::RuntimeOptions {
            model: Some("gpt-5.5".into()),
            fast_mode: true,
            // AC-RUN5: Launch Agent does not read these two.
            runtime_target: Some(gwt_agent::LaunchRuntimeTarget::Docker),
            windows_shell: Some(gwt_agent::WindowsShellKind::CommandPrompt),
            ..Default::default()
        };
        Ok(())
    })
    .unwrap();
    let context = runtime.project_context("tab-1").unwrap();
    let mut configured = |saved_skip: bool, issue: Option<u64>| {
        gwt::execution_environments::mutate(|store| {
            store.environments[0].runtime.skip_permissions = saved_skip;
            Ok(())
        })
        .unwrap();
        runtime
            .open_launch_wizard_for_branch("tab-1", &repo, "feature/demo", issue, None)
            .unwrap();
        runtime.handle_launch_wizard_action(
            &context,
            gwt::LaunchWizardAction::UseStartMethod {
                method: gwt::LaunchWizardStartMethodKind::ConfigureAndStart,
            },
        );
        match runtime.launch_wizard_state_outbound(&context).event {
            BackendEvent::LaunchWizardState { wizard: Some(view) } => {
                assert_eq!(view.selected_agent_id, "codex");
                assert_eq!(view.issue_plan.is_some(), issue.is_some());
                assert_eq!(view.selected_runtime_target, "host");
                assert_eq!(view.selected_docker_service, None);
                (
                    view.selected_model == "gpt-5.5",
                    view.skip_permissions,
                    view.codex_speed == gwt_agent::CodexSpeed::Fast,
                )
            }
            _ => panic!("the wizard is open"),
        }
    };

    for saved_skip in [true, false] {
        // The Issue's level chooses the model, never a saved one (Issue #9052).
        assert_eq!(configured(saved_skip, Some(42)), (false, true, true));
        assert_eq!(configured(saved_skip, None), (false, true, false));
    }
}

/// tools-and-accounts FR-055: a tool gwt no longer works with is no choice,
/// also where the project saved nothing else and the computer has no other.
#[test]
fn an_issue_launch_never_names_a_retired_tool() {
    let temp = tempfile::tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let sessions = temp.path().join("sessions");
    gwt::agent_names::read_project_roster(&repo, &sessions).unwrap();
    configure_owner_fixture_tools(&repo, &["hermes"]);
    let (_, tools) = super::wizard::issue_plan_tools(&repo, 42, &[], false);
    let shown: Vec<_> = tools
        .iter()
        .map(|tool| (tool.tool.as_deref(), tool.unavailable_reason.as_deref()))
        .collect();
    let none = "This project has no tool to start with. Look in Tools and accounts.";
    assert_eq!(shown, [(None, Some(none))]);
}
