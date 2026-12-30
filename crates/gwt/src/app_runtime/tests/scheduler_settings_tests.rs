use super::*;

#[test]
fn app_runtime_scheduler_profiles_choices_reuse_wizard_sources_without_rewriting_profiles() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let hermes_home = temp.path().join("hermes");
    fs::create_dir_all(&hermes_home).expect("isolated Hermes home");
    fs::write(
        hermes_home.join("config.yaml"),
        "model:\n  provider: fixture\n  default: fixture-default\nproviders:\n  fixture:\n    models: [fixture-first, fixture-default, fixture-second]\n  other:\n    models: [other-provider-model]\n",
    )
    .expect("Hermes model suggestions");
    let _hermes_home = ScopedEnvOverride::set("HERMES_HOME", &hermes_home);
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    fs::write(
        repo.join("compose.yaml"),
        "services:\n  app:\n    image: alpine\n  worker:\n    image: alpine\n",
    )
    .expect("compose services");
    let mut profile = pool_profile("codex");
    profile.model = Some("saved-unknown-model".into());
    profile.reasoning = Some("high".into());
    let (mut runtime, _, opened) =
        open_agent_settings_sets(temp.path(), &repo, vec![profile.clone()]);
    let wizard = agent_settings_view(&opened);
    profile.agent_member_id = wizard.selected_agent_member_id.clone();
    let wizard_models = wizard
        .model_options
        .iter()
        .map(|option| option.value.as_str())
        .collect::<Vec<_>>();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let before = fs::read(&prefs_path).expect("saved profiles");
    let mut custom = agent_settings_option("fixture-candidate", "Fixture Candidate");
    custom.custom_agent = Some(
        serde_json::from_value(serde_json::json!({
            "id": "fixture-candidate", "display_name": "Fixture Candidate",
            "type": "command", "command": "fixture-candidate-cli"
        }))
        .expect("configured custom agent"),
    );
    let mut agent_options = runtime.launch_wizard_cache.agent_options();
    agent_options.push(custom);
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
        &temp.path().join("sessions"),
        agent_options,
    );
    let events =
        runtime.handle_frontend_event("client-1".into(), FrontendEvent::GetSchedulerProfiles);
    let snapshot = events
        .iter()
        .find_map(|event| match &event.event {
            event @ BackendEvent::SchedulerProfiles { .. } => {
                Some(serde_json::to_value(event).unwrap())
            }
            _ => None,
        })
        .expect("profiles snapshot");
    assert_eq!(
        snapshot["profiles"][0],
        serde_json::to_value(&profile).unwrap()
    );
    let choices = &snapshot["choices"];
    let agents = choices["agents"].as_array().expect("agent choice catalog");
    let codex = agents.iter().find(|agent| agent["id"] == "codex").unwrap();
    assert_eq!(codex["name"], "Codex");
    assert_eq!(codex["is_custom"], false);
    let custom = agents
        .iter()
        .find(|agent| agent["id"] == "fixture-candidate")
        .expect("configured custom choice");
    assert_eq!(custom["name"], "Fixture Candidate");
    assert_eq!(custom["is_custom"], true);
    assert_eq!(
        codex["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| model["value"].as_str().unwrap())
            .collect::<Vec<_>>(),
        wizard_models,
        "Candidates and Wizard share the same model rows"
    );
    assert_eq!(codex["default_model"], wizard_models[0]);
    assert_eq!(codex["models"][0]["default_reasoning"], "low");
    assert_eq!(codex["supports_fast_mode"], true);
    assert_eq!(
        codex["session_modes"],
        serde_json::json!(["Normal", "Continue", "Resume"])
    );
    let claude = agents.iter().find(|agent| agent["id"] == "claude").unwrap();
    assert_eq!(claude["default_model"], "");
    assert_eq!(claude["models"][0]["default_reasoning"], "auto");
    let grok = agents.iter().find(|agent| agent["id"] == "grok").unwrap();
    assert_eq!(grok["supports_model_input"], true);
    assert_eq!(grok["supports_fast_mode"], false);
    assert_eq!(
        grok["session_modes"],
        serde_json::json!(["Normal", "Continue"])
    );
    let opencode = agents
        .iter()
        .find(|agent| agent["id"] == "opencode")
        .unwrap();
    assert_eq!(
        opencode["supports_skip_permissions"], true,
        "the provider supports an environment overlay without a CLI flag"
    );
    let openclaw = agents
        .iter()
        .find(|agent| agent["id"] == "openclaw")
        .unwrap();
    assert_eq!(openclaw["supports_skip_permissions"], false);
    assert_eq!(openclaw["session_modes"], serde_json::json!(["Normal"]));
    let hermes = agents.iter().find(|agent| agent["id"] == "hermes").unwrap();
    assert_eq!(hermes["supports_model_input"], true);
    assert_eq!(hermes["models"], serde_json::json!([]));
    assert_eq!(
        hermes["model_suggestions"],
        serde_json::json!(["fixture-default", "fixture-first", "fixture-second"]),
        "Hermes suggestions follow its configured default provider without restricting free-text models"
    );
    assert_eq!(codex["model_suggestions"], serde_json::json!([]));
    assert_eq!(
        choices["docker_services"],
        serde_json::json!(["app", "worker"])
    );
    assert_eq!(choices["default_docker_service"], "app");
    assert_eq!(
        fs::read(&prefs_path).unwrap(),
        before,
        "reading choices cannot normalize saved values"
    );
    profile.agent_id = "Codex".into();
    profile.reasoning = None;
    let alias_choices = runtime.scheduler_profile_choices(&repo, &[profile]);
    let alias_codex = alias_choices
        .agents
        .iter()
        .find(|agent| agent.id == "codex")
        .unwrap();
    assert_eq!(
        alias_codex.default_reasoning.as_deref(),
        Some("medium"),
        "saved agent aliases retain the reasoning catalog for their unlisted model"
    );
}

#[test]
fn issue_5646_restart_preview_reports_twelve_agents_and_issues_without_applying() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let mut tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut persisted = tab.workspace.persisted().clone();
    for number in 1..=12 {
        let mut window = sample_window(
            &format!("agent-{number}"),
            WindowPreset::Agent,
            WindowProcessStatus::Running,
        );
        window.linked_issue_number = Some(5600 + number);
        window.z_index = number as u32;
        persisted.windows.push(window);
    }
    persisted.next_z_index = 13;
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    for number in 1..=12 {
        insert_test_pane_runtime(&mut runtime, &format!("tab-1::agent-{number}"));
    }
    // Two agents have a Session, and only the first runs in a seat host.
    for number in 1..=2 {
        let window_id = format!("tab-1::agent-{number}");
        runtime.active_agent_sessions.insert(
            window_id.clone(),
            ActiveAgentSession {
                window_id,
                session_id: format!("session-{number}"),
                agent_id: "codex".into(),
                branch_name: "work/hosted".into(),
                display_name: "Codex".into(),
                worktree_path: repo.clone(),
                agent_project_root: repo.display().to_string(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                tab_id: "tab-1".into(),
            },
        );
    }
    for session in ["session-1", "session-elsewhere"] {
        let seat = gwt_core::paths::gwt_seats_dir().join(session);
        fs::create_dir_all(&seat).unwrap();
        let record = serde_json::json!({
            "protocol": 1, "version": "1", "seat_id": session, "socket": seat.join("s"),
            "token": "t", "host_pid": 1, "child_pid": 1, "started_at_ms": 1,
            "labels": {"session_id": session},
        });
        fs::write(seat.join("seat.json"), record.to_string()).unwrap();
    }
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    assert!(runtime
        .get_update_restart_impact_events("client", "preview-1")
        .is_empty());
    drain_queued_blocking_tasks(&tasks);
    let events = recorded.lock().unwrap();
    let dispatch = events
        .iter()
        .find_map(|event| match event {
            UserEvent::Dispatch(events) => Some(events),
            _ => None,
        })
        .expect("preview reply");
    assert!(
        matches!(&dispatch[0].event, BackendEvent::UpdateRestartImpact {
        request_id, blocking, issue_numbers, continuing_agents: 1, error: None,
    } if request_id == "preview-1" && blocking.len() == 12 && issue_numbers == &(5601..=5612).collect::<Vec<_>>())
    );
    assert!(events
        .iter()
        .all(|event| matches!(event, UserEvent::Dispatch(_))));
    drop(events);
    for number in 1..=12 {
        close_test_owner_runtime(&mut runtime, &format!("tab-1::agent-{number}"));
    }
}

#[test]
fn issue_5646_explicit_wait_uses_the_existing_manual_drain_without_restarting() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let payload = temp.path().join("payload");
    fs::write(&payload, "prepared").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "99.0.0".into(),
        asset_url: "https://example.invalid/update".into(),
        payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
        downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
        auto_apply_deferred: true,
        target_exe: None,
    })
    .unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab",
        "agent",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab"));
    runtime.rebuild_window_lookup();
    let events = runtime.apply_update_when_idle_events("client");
    assert!(
        recorded.lock().unwrap().is_empty(),
        "waiting never requests a restart"
    );
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap();
    let drain = prefs.update_drain.expect("existing drain raised");
    assert_eq!(drain.automatic, Some(false));
    assert_eq!(drain.version, "99.0.0");
    assert!(
        !gwt_core::update::load_pending_update_manifest()
            .unwrap()
            .auto_apply_deferred
    );
    assert!(events.iter().any(|event| matches!(&event.event, BackendEvent::SchedulerStatus { status } if status.update_drain.is_some())));
}

#[test]
fn issue_5646_failed_wait_keeps_apply_deferred_and_reports_the_failure() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let payload = temp.path().join("payload");
    fs::write(&payload, "prepared").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "99.0.0".into(),
        asset_url: "https://example.invalid/update".into(),
        payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
        downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab",
        "agent",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab"));
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    // Reading absent prefs is valid, but their writer lock cannot be opened.
    fs::create_dir_all(prefs_path.with_extension("lock")).unwrap();
    assert!(gwt::load_scheduler_prefs(&prefs_path).is_ok());
    let events = runtime.apply_update_when_idle_events("client");
    assert!(
        gwt_core::update::load_pending_update_manifest()
            .unwrap()
            .auto_apply_deferred
    );
    assert!(events.iter().any(|event| matches!(
        &event.event, BackendEvent::UpdateApplyError { stage: Some(stage), .. }
            if stage == "Apply after agents finish"
    ) && event.target
        == gwt::project_transport::DispatchTarget::Client("client".into())));
    assert!(
        recorded.lock().unwrap().is_empty(),
        "failed waiting never restarts"
    );
}

#[test]
fn app_runtime_update_settings_protocol_belongs_to_update_domain() {
    assert!(serde_json::from_value::<FrontendEvent>(serde_json::json!({
        "kind": "set_issue_monitor_auto_apply_updates", "enabled": true
    }))
    .is_err());
    for request in [
        serde_json::json!({ "kind": "get_update_settings" }),
        serde_json::json!({ "kind": "set_auto_apply_updates", "enabled": false }),
    ] {
        assert!(serde_json::from_value::<FrontendEvent>(request).is_ok());
    }
}

#[test]
fn app_runtime_update_settings_retains_live_drain_blockers() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let prefs = gwt::SchedulerPrefs {
        update_drain: Some(gwt::SchedulerUpdateDrain {
            version: "99.0.0".into(),
            since: "2026-10-14T00:00:00Z".into(),
            reason: gwt::SchedulerUpdateDrainReason::Manual,
            automatic: Some(false),
            blocking: Vec::new(),
        }),
        ..Default::default()
    };
    gwt::save_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), &prefs).unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    insert_test_pane_runtime(&mut runtime, "tab-1::agent-1");
    assert!(
        matches!(runtime.update_settings_event(Some(&repo)), BackendEvent::UpdateSettings { status, .. }
        if status.update_drain.as_ref().unwrap().blocking.iter().any(|blocker| matches!(blocker, gwt::update_drain::UpdateBlocker::ActivePane { .. })))
    );
    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
}

#[test]
fn app_runtime_system_settings_get_survives_a_corrupt_legacy_auto_apply_project() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let runtime = sample_runtime(temp.path(), Vec::new(), None);
    let config_path = gwt_core::paths::gwt_config_path();
    fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    fs::write(&config_path, "[ai]\nlanguage = 'ja'\n").unwrap();
    let legacy_path =
        gwt_core::paths::gwt_projects_dir().join("legacy/project-state/issue-monitor.json");
    fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    fs::write(&legacy_path, "invalid legacy prefs").unwrap();

    let events = runtime.system_settings_get_events("client-1".to_string());
    assert!(matches!(
        &events[0].event,
        BackendEvent::SystemSettings { language, auto_apply_updates: false, .. }
            if language == "ja"
    ));
    assert_eq!(gwt::update_settings::configured().unwrap(), None);
    assert!(
        !fs::read_to_string(&config_path)
            .unwrap()
            .contains("auto_apply_updates"),
        "an unreadable legacy value must not be migrated to durable OFF"
    );

    fs::write(&legacy_path, r#"{"autonomous_mode":true}"#).unwrap();
    let events = runtime.system_settings_get_events("client-1".to_string());
    assert!(matches!(
        events[0].event,
        BackendEvent::SystemSettings {
            auto_apply_updates: true,
            ..
        }
    ));
    assert_eq!(gwt::update_settings::configured().unwrap(), Some(true));
}

#[test]
fn app_runtime_scheduler_profiles_get_returns_the_saved_pool_for_the_requesting_project() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let first_root = temp.path().join("first");
    let second_root = temp.path().join("second");
    let mut codex = pool_profile("codex");
    codex.model = Some("gpt-6-astra".to_string());
    codex.reasoning = Some("high".to_string());
    codex.version = Some("0.159.2".to_string());
    codex.fast_mode = true;
    codex.skip_permissions = true;
    codex.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
    codex.docker_service = Some("agent".to_string());
    codex.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Restart;
    codex.prefer_for = vec!["type:fix".to_string()];
    let first_pool = vec![pool_profile("claude"), codex];
    let second_pool = vec![pool_profile("grok")];
    for (root, profiles) in [(&first_root, &first_pool), (&second_root, &second_pool)] {
        fs::create_dir_all(root).expect("create repo");
        init_repo(root);
        let mut prefs = gwt::SchedulerPrefs::default();
        prefs.set_launch_profile_pool(profiles.clone());
        gwt::save_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root), &prefs)
            .expect("save profiles");
    }
    let tabs = vec![
        sample_project_tab("first", "First", first_root.clone(), ProjectKind::Git, &[]),
        sample_project_tab(
            "second",
            "Second",
            second_root.clone(),
            ProjectKind::Git,
            &[],
        ),
    ];
    let (mut runtime, _) = sample_runtime_with_events(temp.path(), tabs, Some("first"));

    for (tab_id, root, profiles) in [
        ("first", &first_root, &first_pool),
        ("second", &second_root, &second_pool),
    ] {
        let context = runtime.project_context(tab_id).expect("project context");
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(root);
        let before = fs::read(&prefs_path).expect("read prefs before get");
        let request: FrontendEvent =
            serde_json::from_value(serde_json::json!({ "kind": "get_issue_monitor_profiles" }))
                .expect("profiles get wire request");
        let events = runtime.handle_frontend_event_in_scope(
            format!("client-{tab_id}"),
            request,
            &gwt::project_transport::ClientScope::Project(context.project_key),
        );

        assert_eq!(events.len(), 1, "one authoritative snapshot: {events:?}");
        assert_eq!(
            events[0].target,
            gwt::project_transport::DispatchTarget::Client(format!("client-{tab_id}"))
        );
        let mut snapshot = serde_json::to_value(&events[0].event).expect("serialize profiles");
        assert!(snapshot["choices"]["agents"].is_array());
        snapshot.as_object_mut().unwrap().remove("choices");
        assert_eq!(
            snapshot,
            serde_json::json!({
                "kind": "issue_monitor_profiles",
                "project_root": root.display().to_string(),
                "profiles": profiles,
            })
        );
        let policy = events[0].event.delivery_policy();
        assert_eq!(
            policy.delivery,
            gwt::protocol::BackendEventDeliveryClass::Snapshot
        );
        assert_eq!(
            policy.backpressure,
            gwt::protocol::BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
        assert_eq!(fs::read(prefs_path).expect("read prefs after get"), before);
    }
}

#[test]
fn app_runtime_scheduler_profiles_get_preserves_the_snapshot_when_prefs_cannot_be_read() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    fs::create_dir_all(prefs_path.parent().expect("prefs parent")).expect("create prefs dir");
    fs::write(&prefs_path, "invalid prefs").expect("corrupt prefs");
    let request: FrontendEvent =
        serde_json::from_value(serde_json::json!({ "kind": "get_issue_monitor_profiles" }))
            .expect("profiles get wire request");

    let events = runtime.handle_frontend_event("client-1".to_string(), request);

    assert_eq!(
        events.len(),
        1,
        "failed get must not replace the saved pool"
    );
    assert_eq!(
        events[0].target,
        gwt::project_transport::DispatchTarget::Client("client-1".to_string())
    );
    assert!(matches!(
        &events[0].event,
        BackendEvent::SchedulerToast { level, message, issue_number: None, .. }
            if level == "error" && message.contains("profiles")
    ));
    assert_eq!(
        fs::read_to_string(prefs_path).expect("prefs preserved"),
        "invalid prefs"
    );
}

#[test]
fn app_runtime_scheduler_configure_profile_shows_the_saved_head_while_it_is_held() {
    // Issue #4366 AC-6: a hold on the saved head's provider must not change
    // what Agent Settings shows. The form used to open on the launch choice,
    // which skips held providers — so it read as the fallback agent, and
    // saving it unchanged replaced the operator's head with that fallback.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut seeded = gwt::SchedulerPrefs::default();
    // The saved head carries a non-default reasoning level, so the profile the
    // form is filled from shows in what an unchanged save would write.
    let mut saved_head = pool_profile("codex");
    saved_head.model = Some("gpt-6-astra".to_string());
    saved_head.reasoning = Some("high".to_string());
    seeded.set_launch_profile_pool(vec![saved_head, pool_profile("claude")]);
    seeded
        .provider_quota_holds
        .insert("codex".to_string(), "2099-01-01T00:00:00Z".to_string());
    gwt::save_scheduler_prefs(&prefs_path, &seeded).expect("seed held pool");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SchedulerConfigureProfile,
    );
    let view = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::LaunchWizardState {
                wizard: Some(wizard),
            } => Some(wizard.as_ref()),
            _ => None,
        })
        .expect("launch wizard view");
    let pool = view
        .scheduler_pool
        .as_ref()
        .expect("Agent Settings lists the saved candidates as its sets");
    assert_eq!(pool.active_index, 0);
    assert_eq!(
        view.selected_agent_id, "codex",
        "the form opens on the saved head, not on the held fallback: {pool:?}"
    );
    assert_eq!(
        pool.sets
            .iter()
            .map(|set| set.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["codex", "claude"],
        "saving the form unchanged must not switch the saved head to the fallback: {pool:?}"
    );
    // The agent picker follows the installed agents in this environment, so
    // the profile the form was filled from shows in what the save would
    // write: an unchanged save must leave the saved pool exactly as it is.
    let saved_summary = test_monitor_with_prefs(gwt::SchedulerConfig::default(), seeded)
        .status_view()
        .launch_profile_summary;
    assert_eq!(
        pool.resulting_summary, saved_summary,
        "the form must open on the saved head's own model and reasoning: {pool:?}"
    );
}

#[test]
fn app_runtime_scheduler_configure_profile_saves_global_profile_without_launching() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let autonomous_tuning = gwt::scheduler::AutonomousTuning {
        max_attempts: 9,
        review_model: Some("gpt-5.5-review".to_string()),
        ..gwt::scheduler::AutonomousTuning::default()
    };
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            autonomous_tuning: autonomous_tuning.clone(),
            last_scan_driver: Some(gwt::SchedulerScanDriver {
                kind: gwt::SchedulerScanDriverKind::GuiFrontDoor,
                pid: u32::MAX,
                at: "2026-10-17T04:00:00Z".to_string(),
            }),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed Issues prefs");
    // The fence's driver-clear write must preserve the profile transaction's inputs.
    let (fenced, _authority_lease) = {
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        gwt::establish_scheduler_authority_fence(
            &prefs_path,
            &gwt::SchedulerAuthorityFence::current_process(),
            |_| false,
        )
    }
    .expect("establish exclusive fence");
    assert!(fenced.last_scan_driver.is_none());
    assert_eq!(fenced.effect_authority_epoch, 0);
    assert!(fenced.launch_profile.is_none());
    assert_eq!(fenced.autonomous_tuning, autonomous_tuning);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SchedulerConfigureProfile,
    );

    assert!(events.iter().any(|event| {
        matches!(
            &event.event,
            BackendEvent::SchedulerToast { message, issue_number, .. }
                if message == "Scheduler settings opened" && issue_number.is_none()
        )
    }));
    let view = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::LaunchWizardState {
                wizard: Some(wizard),
            } => Some(wizard.as_ref()),
            _ => None,
        })
        .expect("launch wizard view");
    assert_eq!(view.title, "Configure Issues");
    assert_eq!(view.linked_issue_number, None);
    assert_eq!(view.primary_action_label, "Continue");
    let save_context = runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("launch wizard")
        .scheduler_profile_save
        .as_ref()
        .expect("profile save context");
    assert_eq!(save_context.issue_number, None);
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .as_ref()
            .expect("launch wizard")
            .wizard
            .initial_prompt,
        ""
    );

    runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::SetModel {
            model: "gpt-6-luna".to_string(),
        },
    );
    runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::SetReasoning {
            reasoning: "high".to_string(),
        },
    );
    runtime.handle_launch_wizard_action(&runtime.test_context(), LaunchWizardAction::Submit);
    wait_for_recorded_event(
        "global Issues settings runtime resolution",
        &recorded_events,
        |events| {
            events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::LaunchWizardRuntimeResolved { .. }
                )
            })
        },
    );
    let resolved_event = {
        let mut events = recorded_events.lock().expect("event log");
        events
            .iter()
            .position(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::LaunchWizardRuntimeResolved { .. }
                )
            })
            .map(|index| events.remove(index))
            .expect("runtime resolved event")
    };
    let UserEvent::LaunchWizardRuntimeResolved { wizard_id, result } = resolved_event else {
        unreachable!("matched above")
    };
    runtime.handle_launch_wizard_runtime_resolved(wizard_id, *result);
    let _confirm_events =
        runtime.handle_launch_wizard_action(&runtime.test_context(), LaunchWizardAction::Submit);
    let saved_events = {
        // Verify profile contents independently of the host's prefs lock/fsync latency.
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        runtime.handle_launch_wizard_action(&runtime.test_context(), LaunchWizardAction::Submit)
    };

    assert!(
        saved_events.iter().any(|event| {
            matches!(
                &event.event,
                BackendEvent::SchedulerToast { message, issue_number, .. }
                    if message == "Scheduler settings saved" && issue_number.is_none()
            )
        }),
        "global profile save must commit successfully: {saved_events:#?}"
    );
    assert!(runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .is_none());
    assert!(
        runtime.window_details.is_empty(),
        "saving global Issues settings must not spawn an agent window"
    );

    let prefs = gwt::load_scheduler_prefs(&prefs_path).expect("load Issues prefs");
    assert_eq!(prefs.effect_authority_epoch, 1);
    assert!(prefs.last_scan_driver.is_none());
    let profile = prefs.launch_profile.expect("saved launch profile");
    assert_eq!(profile.agent_id, "codex");
    assert_eq!(profile.model.as_deref(), Some("gpt-6-luna"));
    assert_eq!(profile.reasoning.as_deref(), Some("high"));
    assert_eq!(
        prefs.autonomous_tuning, autonomous_tuning,
        "Agent settings save must not rewrite autonomous tuning fields"
    );
}

#[test]
fn app_runtime_agent_settings_update_preserves_the_saved_profile_and_wizard() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let profile = codex_scheduler_launch_profile();
    let (mut runtime, recorded, opened) =
        open_agent_settings_sets(temp.path(), &repo, vec![profile]);
    let before = agent_settings_view(&opened);
    assert_eq!(before.selected_launch_target, "agent");
    assert!(before.error.is_none());
    let model = before.selected_model.clone();
    let reasoning = before.selected_reasoning.clone();
    // The update must never run the host's real package manager in a test.
    let bin = write_fixture_runners(temp.path(), &["npm", "codex"]);
    let mut settings = Settings::default();
    pin_launch_agents(&mut settings, &bin);
    let _path = ScopedEnvOverride::set(
        "PATH",
        &settings.profiles.get("default").unwrap().env_vars["PATH"],
    );
    write_profile_config(runtime.profile_config_path.as_ref().unwrap(), &settings);
    let context = runtime.test_context();
    let wizard_id = runtime
        .launch_wizard_for(&context)
        .unwrap()
        .wizard_id
        .clone();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let prefs_before = fs::read(&prefs_path).unwrap();

    let events = runtime.handle_launch_wizard_action(&context, LaunchWizardAction::RunAgentSetup);
    let updated = agent_settings_view(&events);
    assert!(updated.error.is_none(), "{:?}", updated.error);
    assert_eq!(updated.selected_launch_target, "agent");
    assert_eq!(updated.selected_model, model);
    assert_eq!(updated.selected_reasoning, reasoning);
    assert_eq!(
        runtime.launch_wizard_for(&context).unwrap().wizard_id,
        wizard_id
    );
    assert_eq!(fs::read(&prefs_path).unwrap(), prefs_before);
    assert!(runtime.runtimes.is_empty());
    assert!(updated.agent_setup.as_ref().unwrap().pending);
    wait_for_recorded_event("CLI update result", &recorded, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::LaunchWizardAgentUpdated { .. }
            )
        })
    });
    let (result_id, result) = recorded
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match recorded_project_payload(event) {
            UserEvent::LaunchWizardAgentUpdated { wizard_id, result } => {
                Some((wizard_id.clone(), result.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(result_id, wizard_id);
    let completed = runtime.handle_launch_wizard_agent_updated(result_id, *result);
    let view = agent_settings_view(&completed);
    assert!(!view.agent_setup.as_ref().unwrap().pending);
    assert!(view
        .agent_setup
        .as_ref()
        .unwrap()
        .status
        .as_ref()
        .unwrap()
        .contains("1.2.3"));
    assert_eq!(view.selected_model, model);
    assert_eq!(view.selected_reasoning, reasoning);
    assert_eq!(
        runtime.launch_wizard_for(&context).unwrap().wizard_id,
        wizard_id
    );
    assert_eq!(fs::read(&prefs_path).unwrap(), prefs_before);
    assert_eq!(
        runtime
            .launch_wizard_cache
            .agent_options()
            .into_iter()
            .find(|agent| agent.id == "codex")
            .unwrap()
            .installed_version
            .as_deref(),
        Some("1.2.3")
    );
}

#[test]
fn app_runtime_scheduler_agent_settings_preserves_an_undetected_saved_agent() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let mut codex = pool_profile("codex");
    codex.version = Some("0.121.0".to_string());
    codex.prefer_for = vec!["type:fix".to_string()];
    let (mut runtime, _, initial) =
        open_agent_settings_sets(temp.path(), &repo, vec![codex.clone()]);
    codex.agent_member_id = agent_settings_view(&initial)
        .selected_agent_member_id
        .clone();
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
        &temp.path().join("sessions"),
        vec![agent_settings_option("claude", "Claude Code")],
    );
    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SchedulerConfigureProfile,
    );
    assert_eq!(
        agent_settings_set_agents(agent_settings_view(&events)),
        ["codex"]
    );
    assert_eq!(
        runtime
            .launch_wizard_for(&runtime.test_context())
            .unwrap()
            .wizard
            .agent_id,
        "codex"
    );
    let events =
        runtime.handle_launch_wizard_action(&runtime.test_context(), LaunchWizardAction::Submit);
    assert!(agent_settings_view(&events).error.is_some());
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
        .expect("read unchanged pool");
    assert_eq!(prefs.launch_profile_pool(), [codex]);
}

#[test]
fn app_runtime_scheduler_agent_settings_sets_are_added_reordered_and_saved_in_order() {
    // Issue #4911 AC-1/AC-3/AC-5/AC-7: `＋` adds a set edited through the same
    // form, a set can be moved to the front, an agent cannot appear twice, and
    // the save writes the sets in the order `issue.monitor.profiles` reports.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let mut codex = pool_profile("codex");
    codex.prefer_for = vec!["type:fix".to_string()];
    let mut claude = pool_profile("claude");
    claude.skip_permissions = true;
    let (mut runtime, recorded_events, events) =
        open_agent_settings_sets(temp.path(), &repo, vec![codex, claude.clone()]);

    let view = agent_settings_view(&events);
    assert_eq!(
        view.agent_options
            .iter()
            .map(|option| option.value.as_str())
            .collect::<std::collections::BTreeSet<_>>(),
        std::collections::BTreeSet::from(["claude", "codex", "grok"]),
        "the form offers the tools and no registered agent"
    );
    let selected_member = view.selected_agent_member_id.as_ref().unwrap();
    assert_eq!(
        view.scheduler_pool.as_ref().unwrap().sets[0]
            .agent_member_id
            .as_ref(),
        Some(selected_member)
    );
    claude.agent_member_id = view.scheduler_pool.as_ref().unwrap().sets[1]
        .agent_member_id
        .clone();
    assert_eq!(agent_settings_set_agents(view), vec!["codex", "claude"]);
    let pool = view.scheduler_pool.as_ref().expect("pool view");
    assert_eq!(pool.active_index, 0);
    assert!(pool.remove_disabled_reason.is_none());
    assert!(pool.add_disabled_reason.is_none());

    // An edit to the open set survives opening another one.
    runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::SetReasoning {
            reasoning: "high".to_string(),
        },
    );
    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::AddAgentSettingsSet,
    );
    let view = agent_settings_view(&events);
    assert_eq!(
        agent_settings_set_agents(view),
        vec!["codex", "claude", "grok"],
        "the new set takes the first agent no other set uses"
    );
    let pool = view.scheduler_pool.as_ref().expect("pool view");
    assert_eq!(pool.active_index, 2, "the new set opens for editing");
    assert_eq!(
        view.answered_actions, 2,
        "the form of another set goes on counting (launch-wizard FR-188)"
    );
    assert_eq!(view.selected_agent_id, "grok");
    assert!(
        pool.add_disabled_reason.is_some(),
        "every offered agent now has a set: {pool:?}"
    );

    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::SetAgentMember {
            agent_member_id: pool.sets[0].agent_member_id.clone().unwrap(),
        },
    );
    let view = agent_settings_view(&events);
    assert!(
        view.error
            .as_deref()
            .is_some_and(|error| error.contains("Agent Settings 1")),
        "a second set for the same agent is refused and names the set that has it: {:?}",
        view.error
    );
    assert_eq!(view.answered_actions, 3, "a refusal is an answer too");
    assert_eq!(view.selected_agent_id, "grok");

    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::MoveAgentSettingsSet { index: 2, to: 0 },
    );
    let view = agent_settings_view(&events);
    assert_eq!(
        agent_settings_set_agents(view),
        vec!["grok", "codex", "claude"]
    );
    let pool = view.scheduler_pool.as_ref().expect("pool view");
    assert_eq!(pool.active_index, 0, "the open set moves with its form");
    let previewed_summary = pool.resulting_summary.clone();

    let saved_events = {
        // Verify settings and order independently of host fsync latency.
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        save_agent_settings_sets(&mut runtime, &recorded_events)
    };
    assert!(
        saved_events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::SchedulerToast { message, .. } if message == "Scheduler settings saved"
        )),
        "Agent Settings save failed: {saved_events:#?}"
    );

    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
        .expect("load prefs");
    let saved = prefs.launch_profile_pool();
    assert_eq!(
        saved
            .iter()
            .map(|profile| profile.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["grok", "codex", "claude"],
        "the set order is the launch candidate order"
    );
    assert_eq!(
        prefs.launch_profile.as_ref().map(|p| p.agent_id.as_str()),
        Some("grok"),
        "the first set is what the next launch uses"
    );
    assert_eq!(saved[1].reasoning.as_deref(), Some("high"));
    assert_eq!(
        saved[1].prefer_for,
        vec!["type:fix".to_string()],
        "routing tags stay with the set whose agent did not change"
    );
    assert_eq!(saved[2], claude, "a set that was never opened is untouched");
    let status = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs).status_view();
    assert_eq!(
        status.launch_profile_summary, previewed_summary,
        "the form previews the summary the Monitor reports after the save"
    );
    assert_eq!(
        status
            .launch_profile_candidates
            .iter()
            .map(|candidate| candidate.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["grok", "codex", "claude"]
    );
}

#[test]
fn app_runtime_add_settings_set_preserves_unused_same_tool_member_core() {
    let _lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let (mut runtime, recorded, _) = open_agent_settings_sets(
        temp.path(),
        &repo,
        vec![
            pool_profile("codex"),
            pool_profile("claude"),
            pool_profile("grok"),
        ],
    );
    let sessions = temp.path().join("sessions");
    let roster = gwt::agent_names::mutate_project_roster(
        &repo,
        &sessions,
        gwt::agent_names::AgentRosterAction::Add {
            model: None,
            reasoning: None,
            pm_eligible: false,
            name: None,
            agent_id: Some("codex".into()),
        },
        None,
    )
    .unwrap();
    let id = roster.members.last().unwrap().agent_member_id.clone();
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut b = pool_profile("codex");
    b.agent_member_id = Some(id.clone());
    b.model = Some("distinct-model".into());
    b.reasoning = Some("high".into());
    b.version = Some("distinct-version".into());
    b.fast_mode = true;
    b.codex_speed = gwt_agent::CodexSpeed::Ultrafast;
    gwt::try_mutate_scheduler_prefs(&path, |prefs| {
        let mut pool = prefs.launch_profile_pool();
        pool.push(b.clone());
        prefs.set_launch_profile_pool(pool);
        Ok(())
    })
    .unwrap();
    gwt::try_mutate_scheduler_prefs(&path, |prefs| {
        let mut pool = prefs.launch_profile_pool();
        pool.retain(|p| p.agent_member_id.as_deref() != Some(&id));
        prefs.set_launch_profile_pool(pool);
        Ok(())
    })
    .unwrap();
    let core_revision = gwt::agent_registry::SessionMemberSnapshot::load()
        .unwrap()
        .implementation_core(&id)
        .unwrap()
        .1;
    let tuning = serde_json::from_value(serde_json::json!({
        "member_id": id, "model": b.model, "reasoning": b.reasoning,
        "runtime_target": "Docker",
        "expected_core_revision": core_revision,
    }))
    .unwrap();
    assert!(gwt::agent_registry::set_member_tuning(&tuning)
        .error
        .is_none());
    runtime.handle_frontend_event("client-1".into(), FrontendEvent::SchedulerConfigureProfile);
    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::AddAgentSettingsSet,
    );
    let view = agent_settings_view(&events);
    assert_eq!(view.selected_agent_member_id.as_deref(), Some(id.as_str()));
    assert!(!view.skip_permissions);
    assert_eq!(view.codex_speed, gwt_agent::CodexSpeed::Ultrafast);
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    save_agent_settings_sets(&mut runtime, &recorded);
    let prefs = gwt::load_scheduler_prefs(&path).unwrap();
    let saved = gwt::agent_registry::member_profile(&prefs, &id).unwrap();
    assert_eq!(
        (saved.model, saved.reasoning, saved.version, saved.fast_mode),
        (b.model, b.reasoning, b.version, b.fast_mode)
    );
    assert_eq!(saved.codex_speed, gwt_agent::CodexSpeed::Ultrafast);
    assert_eq!(saved.runtime_target, gwt_agent::LaunchRuntimeTarget::Docker);
    assert!(!saved.skip_permissions);
}

#[test]
fn app_runtime_switching_the_agent_of_a_set_uses_that_agents_own_codex_speed() {
    // Issue #4777 AC-046 (2026-11-09): a speed never moves to another agent.
    let _lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let mut codex = pool_profile("codex");
    codex.codex_speed = gwt_agent::CodexSpeed::Ultrafast;
    let (mut runtime, _, events) =
        open_agent_settings_sets(temp.path(), &repo, vec![codex, pool_profile("claude")]);
    let view = agent_settings_view(&events);
    assert_eq!(view.codex_speed, gwt_agent::CodexSpeed::Ultrafast);
    let other = gwt::agent_names::mutate_project_roster(
        &repo,
        &temp.path().join("sessions"),
        gwt::agent_names::AgentRosterAction::Add {
            model: None,
            reasoning: None,
            pm_eligible: false,
            name: None,
            agent_id: Some("codex".into()),
        },
        None,
    )
    .unwrap()
    .members
    .last()
    .unwrap()
    .agent_member_id
    .clone();

    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::SetAgentMember {
            agent_member_id: other.clone(),
        },
    );

    let view = agent_settings_view(&events);
    assert_eq!(
        view.selected_agent_member_id.as_deref(),
        Some(other.as_str())
    );
    assert_eq!(view.codex_speed, gwt_agent::CodexSpeed::Off);
}

#[test]
fn app_runtime_scheduler_agent_settings_keeps_a_runtime_the_form_was_not_asked_about() {
    // Issue #4911 AC-5: the form only asks where a set runs in its Runtime
    // step and reads Host before that, so leaving a set for another one must
    // not turn a saved Docker candidate into a Host one.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let mut codex = pool_profile("codex");
    codex.version = Some("0.121.0".to_string());
    codex.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
    codex.docker_service = Some("gwt".to_string());
    codex.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Restart;
    let (mut runtime, recorded_events, initial) = open_agent_settings_sets(
        temp.path(),
        &repo,
        vec![codex.clone(), pool_profile("claude")],
    );
    codex.agent_member_id = agent_settings_view(&initial)
        .selected_agent_member_id
        .clone();

    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::SelectAgentSettingsSet { index: 1 },
    );
    let view = agent_settings_view(&events);
    assert_eq!(view.selected_agent_id, "claude");
    let pool = view.scheduler_pool.as_ref().expect("pool view");
    assert!(
        pool.sets[0]
            .summary
            .iter()
            .any(|row| row.label == "Runtime" && row.value == "docker:gwt"),
        "the set that was left still runs where it was saved to run: {pool:?}"
    );
    assert!(
        pool.sets[0]
            .summary
            .iter()
            .any(|row| row.label == "Version" && row.value == "0.159.2"),
        "closed sets must show the detected version, not the ignored saved pin: {pool:?}"
    );

    save_agent_settings_sets(&mut runtime, &recorded_events);

    let saved = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
        .expect("load prefs")
        .launch_profile_pool();
    assert_eq!(
        saved[0], codex,
        "opening a set and leaving it unedited changes nothing about it"
    );
}

#[test]
fn app_runtime_scheduler_agent_settings_runtime_step_starts_from_the_open_set() {
    // Issue #4911 AC-5: the Runtime step proposes where the open set runs. It
    // used to propose the repository's default — Docker wherever a Compose
    // service exists — so saving a Host set unedited rewrote it to Docker.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let (mut runtime, recorded_events, _events) =
        open_agent_settings_sets(temp.path(), &repo, vec![pool_profile("codex")]);

    save_agent_settings_sets_in(&mut runtime, &recorded_events, |hydration| {
        hydration.docker_context = Some(gwt::DockerWizardContext {
            services: vec!["app".to_string()],
            suggested_service: Some("app".to_string()),
        });
    });

    let saved = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
        .expect("load prefs")
        .launch_profile_pool();
    assert_eq!(saved[0].agent_id, "codex");
    assert_eq!(
        saved[0].runtime_target,
        gwt_agent::LaunchRuntimeTarget::Host,
        "a set saved to run on the host still does after an unedited save"
    );
    assert_eq!(saved[0].docker_service, None);
}

#[test]
fn app_runtime_scheduler_agent_settings_keeps_at_least_one_set() {
    // Issue #4911 AC-2/AC-6: `−` removes a set, but the last one stays and the
    // form says why.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let (mut runtime, _recorded_events, _events) = open_agent_settings_sets(
        temp.path(),
        &repo,
        vec![pool_profile("codex"), pool_profile("claude")],
    );

    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::RemoveAgentSettingsSet { index: 0 },
    );
    let view = agent_settings_view(&events);
    assert_eq!(agent_settings_set_agents(view), vec!["claude"]);
    assert_eq!(
        view.selected_agent_id, "claude",
        "removing the open set opens the one that took its place"
    );
    let reason = view
        .scheduler_pool
        .as_ref()
        .and_then(|pool| pool.remove_disabled_reason.clone())
        .expect("the last set says why it cannot be removed");

    let events = runtime.handle_launch_wizard_action(
        &runtime.test_context(),
        LaunchWizardAction::RemoveAgentSettingsSet { index: 0 },
    );
    let view = agent_settings_view(&events);
    assert_eq!(agent_settings_set_agents(view), vec!["claude"]);
    assert_eq!(view.error.as_deref(), Some(reason.as_str()));
}

#[test]
fn app_runtime_scheduler_agent_settings_save_refuses_a_pool_changed_elsewhere() {
    // Issue #4911 AC-8: the form saves the whole pool, so a pool another
    // window or `issue.monitor.profiles.set` changed meanwhile must not be
    // overwritten silently.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let (mut runtime, recorded_events, _events) =
        open_agent_settings_sets(temp.path(), &repo, vec![pool_profile("codex")]);

    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut elsewhere = gwt::load_scheduler_prefs(&prefs_path).expect("load prefs");
    elsewhere.set_launch_profile_pool(vec![pool_profile("claude"), pool_profile("codex")]);
    gwt::save_scheduler_prefs(&prefs_path, &elsewhere).expect("concurrent profiles.set");

    let events = {
        // Check the stale-pool refusal independently of prefs lock/fsync latency.
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        save_agent_settings_sets(&mut runtime, &recorded_events)
    };

    assert!(!events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { message, .. } if message == "Scheduler settings saved"
    )));
    let view = agent_settings_view(&events);
    assert!(
        view.error
            .as_deref()
            .is_some_and(|error| error.contains("changed") && error.contains("Nothing was saved")),
        "the refusal says what happened: {:?}",
        view.error
    );
    let prefs = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert_eq!(
        prefs
            .launch_profile_pool()
            .iter()
            .map(|profile| profile.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["claude", "codex"],
        "the concurrent write survives"
    );
}

#[test]
fn app_runtime_scheduler_profile_save_reports_authority_epoch_overflow() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            effect_authority_epoch: u64::MAX,
            last_scan_driver: Some(gwt::SchedulerScanDriver {
                kind: gwt::SchedulerScanDriverKind::GuiFrontDoor,
                pid: u32::MAX,
                at: "2026-10-17T04:00:00Z".to_string(),
            }),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed max epoch");
    // The fence's driver-clear write must preserve the overflow rejection inputs.
    let (fenced, _authority_lease) = {
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        gwt::establish_scheduler_authority_fence(
            &prefs_path,
            &gwt::SchedulerAuthorityFence::current_process(),
            |_| false,
        )
    }
    .expect("establish exclusive fence");
    assert!(fenced.last_scan_driver.is_none());
    assert_eq!(fenced.effect_authority_epoch, u64::MAX);
    assert!(fenced.launch_profile.is_none());
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let session = sample_ready_agent_launch_wizard_session("tab-1", &repo);
    let request = gwt::LaunchWizardLaunchRequest::Agent(Box::new(
        gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .branch("develop")
            .build(),
    ));

    let events = {
        // Verify the overflow rejection independently of prefs lock/fsync latency.
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        runtime.save_scheduler_profile_from_launch_request(
            session,
            SchedulerProfileSaveContext {
                client_id: "client-1".to_string(),
                issue_number: None,
                pool: Vec::new(),
                sets: None,
            },
            request,
        )
    };

    assert!(!events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { message, .. }
            if message == "Scheduler settings saved"
    )));
    let wizard = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::LaunchWizardState {
                wizard: Some(wizard),
            } => Some(wizard.as_ref()),
            _ => None,
        })
        .expect("overflow keeps wizard open");
    assert_eq!(
        wizard.error.as_deref(),
        Some("Failed to save the scheduler settings: authority epoch overflow")
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert_eq!(persisted.effect_authority_epoch, u64::MAX);
    assert!(persisted.launch_profile.is_none());
    assert!(persisted.last_scan_driver.is_none());
}

#[test]
fn app_runtime_scheduler_start_without_an_account_says_so_and_changes_nothing() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let sessions_dir = temp.path().join("sessions");
    fs::create_dir_all(&sessions_dir).expect("create sessions dir");
    let mut previous = gwt_agent::Session::new(&repo, "develop", gwt_agent::AgentId::Codex);
    previous.model = Some("gpt-5.5".to_string());
    previous.reasoning_level = Some("high".to_string());
    previous.save(&sessions_dir).expect("save previous session");

    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            priority_order: vec![3165, 3214],
            ..Default::default()
        },
    )
    .expect("save stopped monitor without launch profiles");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let before_start = gwt::load_scheduler_prefs(&prefs_path).expect("read saved monitor");
    assert_eq!(before_start.priority_order, vec![3165, 3214]);

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetSchedulerEnabled { enabled: true },
    );

    assert!(events.iter().any(|event| {
        matches!(
            &event.event,
            BackendEvent::ProjectStartRefused { message, needs_account: true }
                if message.starts_with("No account on this computer")
        )
    }));
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_none(),
        "no form opens"
    );
    let status = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("status resets optimistic enabled UI");
    assert!(!status.enabled);
    assert_eq!(status.active_count, 0, "settings must not reserve capacity");
    assert!(
        runtime.window_details.is_empty(),
        "missing saved profile must not spawn an agent window"
    );
    let after_start = gwt::load_scheduler_prefs(&prefs_path).expect("reload saved monitor");
    let mut expected = before_start;
    expected.schema_version = after_start.schema_version;
    assert_eq!(
        serde_json::to_value(&after_start).unwrap(),
        serde_json::to_value(&expected).unwrap(),
        "a refused start leaves the queue, the profiles and the people as they were"
    );
}

#[test]
fn app_runtime_scheduler_auto_launch_prefers_saved_profile() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        max_active_agents: 1,
        launch_profile: Some(sample_scheduler_launch_profile()),
        ..Default::default()
    };
    gwt::save_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), &prefs)
        .expect("save Issues prefs");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let mut agent_options = sample_agent_options();
    agent_options.push(gwt::AgentOption {
        id: "claude".to_string(),
        name: "Claude Code".to_string(),
        available: true,
        installed_version: Some("latest".to_string()),
        custom_agent: None,
    });
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
        &temp.path().join("sessions"),
        agent_options,
    );

    let _events = runtime.auto_launch_scheduler_request_events_for_project(
        &repo,
        3165,
        LinkedIssueKind::Spec,
    );

    assert!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_none(),
        "saved Issues profile must launch silently"
    );
    let agent_window = runtime.tabs[0]
        .workspace
        .persisted()
        .windows
        .iter()
        .find(|window| window.preset == WindowPreset::Agent)
        .expect("agent window");
    assert_eq!(
        agent_window.agent_id.as_deref(),
        Some("claude"),
        "saved profile should override last settings"
    );
    assert!(
        runtime
            .pending_launch_feedback_contexts
            .values()
            .any(|context| context.scheduler_issue_number == Some(3165)),
        "saved-profile auto launch errors must be wired back to Issues"
    );
}

/// launch-profile-candidate-pool AC-019, and the tool of AC-011: whichever tool
/// did the work, its review starts on the other one.
#[test]
fn a_review_starts_on_another_tool_than_the_work_it_reviews() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    // Without a list of Codex's own, the models that ship with gwt count.
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join("codex-home"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    gwt::execution_environments::ensure_accounts(&["codex".into(), "claude".into()]).unwrap();

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, _never_run) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let mut agent_options = sample_agent_options();
    agent_options.push(gwt::AgentOption {
        id: "claude".to_string(),
        name: "Claude Code".to_string(),
        available: true,
        installed_version: Some("latest".to_string()),
        custom_agent: None,
    });
    runtime.launch_wizard_cache =
        LaunchWizardMemoryCache::load_with_agent_options(&runtime.sessions_dir, agent_options);
    gwt::agent_names::mutate_project_roster(
        &repo,
        &runtime.sessions_dir,
        gwt::agent_names::AgentRosterAction::Resize { size: 2 },
        None,
    )
    .unwrap();
    let started = |issue: u64, tool: &str| {
        serde_json::json!({
            "issue_number": issue, "at": "2026-12-25T01:00:00Z", "event": "started", "tool": tool,
        })
        .to_string()
    };
    fs::write(
        gwt::scheduler_prefs_path_for_repo_path(&repo).with_file_name("work-results.jsonl"),
        [started(41, "codex"), started(42, "claude")].join("\n"),
    )
    .unwrap();
    let reviewed_sha = git_stdout(&repo, &["rev-parse", "HEAD"]);
    let review_of = |issue_number: u64| gwt::AutonomousReviewDispatch {
        issue_number,
        pr_number: issue_number + 100,
        reviewed_sha: reviewed_sha.clone(),
        required_criteria: vec!["AC-1".to_string()],
        criterion_texts: Vec::new(),
        diff: "diff --git a/x b/x".to_string(),
        merged_evidence: None,
        linked_issue_kind: LinkedIssueKind::Issue,
        slice: None,
        design: None,
        bundle: Vec::new(),
    };
    let turn = |enabled: bool, autonomous: bool| {
        gwt::try_mutate_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), |prefs| {
            prefs.enabled = enabled;
            prefs.autonomous_mode = autonomous;
            Ok(())
        })
        .unwrap();
    };

    // Scheduler AC-073: the person turned work off just before the window.
    for (enabled, autonomous) in [(false, true), (true, false)] {
        turn(enabled, autonomous);
        runtime.auto_dispatch_scheduler_review_events_for_project(&repo, review_of(41));
        assert!(runtime.tabs[0].workspace.persisted().windows.is_empty());
    }
    turn(true, true);
    for (issue_number, reviewer) in [(41, "claude"), (42, "codex")] {
        let events = runtime
            .auto_dispatch_scheduler_review_events_for_project(&repo, review_of(issue_number));
        let review = runtime.tabs[0]
            .workspace
            .persisted()
            .windows
            .iter()
            .find(|window| window.linked_issue_number == Some(issue_number))
            .unwrap_or_else(|| panic!("the review of #{issue_number} starts: {events:?}"));
        assert_eq!(
            review.agent_id.as_deref(),
            Some(reviewer),
            "the reviewer of #{issue_number}"
        );
        // A review model names a model of the tool that did the work.
        let implementer = if reviewer == "claude" {
            "codex"
        } else {
            "claude"
        };
        for (tool, model) in [
            (reviewer, None),
            (implementer, Some("its-model".to_string())),
        ] {
            assert_eq!(
                super::super::wizard::review_model_for_tool(
                    &repo,
                    issue_number,
                    tool,
                    Some("its-model".into())
                ),
                model,
                "#{issue_number} reviewed by {tool}"
            );
        }
    }
}

#[test]
fn app_runtime_scheduler_does_not_force_a_held_head() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let mut prefs = gwt::SchedulerPrefs {
        launch_profile: Some(codex_scheduler_launch_profile()),
        provider_quota_holds: std::collections::BTreeMap::from([
            ("codex".to_string(), "2999-01-01T04:00:00Z".to_string()),
            ("claude".to_string(), "2999-01-01T04:00:00Z".to_string()),
        ]),
        ..Default::default()
    };
    prefs.set_launch_profile_pool(vec![
        codex_scheduler_launch_profile(),
        claude_scheduler_launch_profile(),
    ]);
    gwt::save_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), &prefs)
        .expect("save prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, queued) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.auto_launch_scheduler_delivery_events_for_project(
        &repo,
        4774,
        LinkedIssueKind::Issue,
        None,
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    drain_queued_blocking_tasks(&queued);
    runtime.handle_scheduler_launch_prepared(take_issue4803_monitor_preparation(&recorded_events));
    assert!(
        runtime.tabs[0]
            .workspace
            .persisted()
            .windows
            .iter()
            .all(|window| window.preset != WindowPreset::Agent),
        "a held pool must refuse"
    );
}

#[test]
fn app_runtime_scheduler_selected_fixed_tool_waits_when_held() {
    // AC42: a migrated [codex, claude] selection waits for its fixed primary tool.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let mut prefs = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        max_active_agents: 1,
        provider_quota_holds: std::collections::BTreeMap::from([(
            "codex".to_string(),
            "2999-01-01T04:00:00Z".to_string(),
        )]),
        ..Default::default()
    };
    prefs.set_launch_profile_pool(vec![
        codex_scheduler_launch_profile(),
        claude_scheduler_launch_profile(),
    ]);
    gwt::save_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), &prefs)
        .expect("save Issues prefs");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let mut agent_options = sample_agent_options();
    agent_options.push(gwt::AgentOption {
        id: "claude".to_string(),
        name: "Claude Code".to_string(),
        available: true,
        installed_version: Some("latest".to_string()),
        custom_agent: None,
    });
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
        &temp.path().join("sessions"),
        agent_options,
    );

    let events = runtime.auto_launch_scheduler_request_events_for_project(
        &repo,
        3914,
        LinkedIssueKind::Spec,
    );

    assert!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_none(),
        "pool launch must stay silent"
    );
    assert!(
        runtime.tabs[0]
            .workspace
            .persisted()
            .windows
            .iter()
            .all(|window| window.preset != WindowPreset::Agent),
        "a held primary never starts another tool"
    );
    assert!(events.iter().any(|event| matches!(&event.event, BackendEvent::SchedulerToast { message, .. } if message.contains("held") || message.contains("Held"))), "waiting must explain the held tool: {events:?}");
}

/// SPEC #3914 FR-007 (PR #3968 review): a non-head selection is reported on
/// the exact-Resume path too, not only when a fresh session is spawned.
#[test]
fn app_runtime_scheduler_resume_waits_for_selected_fixed_tool() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
    let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
    let _pane_url = ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);

    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "resume-skip-reason",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        false,
    );
    // The selected fixed tool is held; preserving the native conversation
    // must not allocate a different person or fall through to another tool.
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&fixture.project_root);
    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).expect("load Monitor prefs");
    prefs.set_launch_profile_pool(vec![
        claude_scheduler_launch_profile(),
        codex_scheduler_launch_profile(),
    ]);
    prefs
        .provider_quota_holds
        .insert("claude".to_string(), "2999-01-01T04:00:00Z".to_string());
    gwt::save_scheduler_prefs(&prefs_path, &prefs).expect("save pooled Monitor prefs");

    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    let events = prepare_monitor_relaunch(
        &mut fixture,
        gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
    );
    assert!(
        fixture.runtime.pending_launch_completions.is_empty(),
        "a held fixed tool cannot queue a physical launch"
    );
    assert!(owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes)
    )
    .unwrap()["panes"]
        .as_array()
        .unwrap()
        .is_empty());
    let saved = gwt_agent::Session::load(
        &fixture
            .sessions_dir
            .join(format!("{}.toml", fixture.source_session_id)),
    )
    .unwrap();
    assert_eq!(
        saved.exact_resume_session_id(),
        Some(fixture.native_conversation_id.as_str())
    );
    assert!(events.iter().any(|event| matches!(&event.event, BackendEvent::SchedulerToast { message, .. } if message.contains("held") || message.contains("Held"))), "the fixed-tool wait is visible");
    fixture.runtime.test_project_owners.clear();
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("only the fixture owner remains")
            .shutdown(),
    );
}

#[test]
fn app_runtime_scheduler_profile_save_switches_the_head_to_a_second_provider() {
    // SPEC #3914 FR-003 / US-7, amended by Issue #4079 AC-1: saving another
    // provider from Agent settings is a switch, so it takes candidate 1 and the
    // `launch_profile` mirror. Appending a candidate is a `profiles.set`
    // operation, not something the settings form does behind the operator.
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut seeded = gwt::SchedulerPrefs::default();
    seeded.set_launch_profile_pool(vec![claude_scheduler_launch_profile()]);
    // What the retired automatic tiers saved stays in the file.
    seeded.launch_auto = Some(serde_json::json!(true));
    seeded.launch_tiers = Some(serde_json::json!([[{"agent_id": "codex"}]]));
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), seeded);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    monitor.terminal_queue_push(&[3165], "operator", &now);
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: None,
        number: 3165,
        title: "SPEC delivery".into(),
        labels: vec![],
        state: gwt::SchedulerIssueState::Open,
        body: Some("<!-- gwt-spec id=3165 version=1 -->".into()),
        url: None,
        readiness: gwt::SchedulerReadiness::Ready,
        updated_at: None,
    });
    assert!(monitor.apply_confirmed_claim(3165, "claim-auto", "host/session", "effect-auto", &now));
    let delivery_id = monitor.pending_launch_delivery_id(3165).unwrap();
    let seeded = monitor.prefs();
    gwt::save_scheduler_prefs(&prefs_path, &seeded).expect("seed prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let session = sample_ready_agent_launch_wizard_session("tab-1", &repo);
    let request = gwt::LaunchWizardLaunchRequest::Agent(Box::new(
        gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .branch("develop")
            .build(),
    ));

    // This content assertion must not depend on fsync finishing within the GUI budget.
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    let events = runtime.save_scheduler_profile_from_launch_request(
        session,
        SchedulerProfileSaveContext {
            client_id: "client-1".to_string(),
            issue_number: None,
            pool: Vec::new(),
            sets: None,
        },
        request,
    );

    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::SchedulerToast { message, .. }
                if message == "Scheduler settings saved"
        )),
        "profile save must commit successfully: {events:?}"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    let pool = persisted.launch_profile_pool();
    assert_eq!(
        pool.iter()
            .map(|profile| profile.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["codex"],
        "the chosen provider replaces candidate 1"
    );
    assert_eq!(
        persisted
            .launch_profile
            .as_ref()
            .map(|profile| profile.agent_id.as_str()),
        Some("codex"),
        "the compatibility mirror follows the pool head"
    );
    assert_eq!(persisted.launch_auto, seeded.launch_auto);
    assert_eq!(persisted.launch_tiers, seeded.launch_tiers);
    assert_eq!(
        persisted
            .pending_launch_deliveries
            .first()
            .map(|delivery| &delivery.delivery_id),
        Some(&delivery_id),
        "saving the pool must preserve a supported SPEC delivery"
    );
}

#[test]
fn app_runtime_scheduler_profile_save_compensates_unowned_unsupported_deliveries() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let mut monitor = test_monitor(gwt::SchedulerConfig::default());
    monitor.set_launch_profile_pool(vec![pool_profile("codex")]);
    monitor.terminal_queue_push(&[3165], "operator", &now);
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: None,
        number: 3165,
        title: "Profile save admission".into(),
        labels: vec![],
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::Ready,
        updated_at: None,
    });
    monitor.record_attempt(3165);
    monitor.set_autonomous_phase(3165, gwt::AutonomousPhase::Implementing);
    assert!(monitor.apply_confirmed_claim(3165, "claim-3165", "host/session", "effect-3165", &now));
    let delivery = monitor.pending_launch_delivery_id(3165).unwrap();
    let original = monitor.prefs();

    // Both the per-Issue head save and whole-pool settings use this transaction.
    for whole_pool in [false, true] {
        gwt::save_scheduler_prefs(&prefs_path, &original).unwrap();
        let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let session = sample_ready_agent_launch_wizard_session("tab-1", &repo);
        let request = gwt::LaunchWizardLaunchRequest::Agent(Box::new(
            gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::OpenClaw)
                .branch("develop")
                .build(),
        ));
        let events = {
            // Test persistence independently of the GUI's filesystem deadline.
            let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
            runtime.save_scheduler_profile_from_launch_request(
                session,
                SchedulerProfileSaveContext {
                    client_id: "client-1".into(),
                    issue_number: Some(3165),
                    pool: original.launch_profile_pool(),
                    sets: whole_pool.then(|| crate::app_runtime::SchedulerAgentSettingsSets {
                        profiles: vec![pool_profile("openclaw")],
                        active: 0,
                        opened_as: None,
                    }),
                },
                request,
            )
        };
        assert!(
            events.iter().any(|event| matches!(
                &event.event,
                BackendEvent::SchedulerToast { message, .. }
                    if message == "Scheduler settings saved"
            )),
            "{events:?}"
        );
        let saved = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(saved.launch_profile_pool()[0].agent_id, "openclaw");
        assert!(
            saved.pending_launch_deliveries.is_empty(),
            "whole_pool={whole_pool}"
        );
        assert_eq!(saved.pending_effects.iter().filter(|effect| matches!(
            &effect.payload,
            gwt::SchedulerEffectPayload::ReleaseClaim { issue_number: 3165, claim_id, owner }
                if claim_id == "claim-3165" && owner == "host/session"
        )).count(), 1);
        let mut stale = monitor.clone();
        stale.rebase_daemon_driver_prefs(&saved);
        assert_eq!(stale.active_count(), 0);
        assert_eq!(stale.attempt_count(3165), 1);
        assert!(stale.autonomous_in_flight_issues().is_empty());
        assert!(stale.take_pending_launch_requests().is_empty());
        assert!(!stale.claim_launch_delivery(3165, &delivery, "gui", 123, "tab::agent", |_| true));
    }
}

#[test]
fn app_runtime_scheduler_auto_launch_without_previous_settings_opens_wizard() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.auto_launch_scheduler_request_events_for_project(
        &repo,
        3165,
        LinkedIssueKind::Spec,
    );

    assert!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_some(),
        "auto launch without saved or last settings must open one settings window"
    );
    assert!(runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("launch wizard")
        .scheduler_profile_save
        .is_some());
    assert!(
        events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::LaunchWizardState { .. })),
        "wizard fallback must broadcast LaunchWizardState so the user can configure settings"
    );
    assert!(
        runtime.window_details.is_empty(),
        "wizard fallback must not silently spawn an agent window"
    );
    assert_eq!(
        runtime
            .project_state(&runtime.test_context()).expect("test project state").launch_wizard
            .as_ref()
            .expect("launch wizard")
            .wizard
            .initial_prompt,
        "$gwt-execute #3165\n\nThis prompt was generated by Issues. It is not a statement, approval, or visual confirmation by a human user."
    );
}

#[test]
fn app_runtime_scheduler_auto_launch_keeps_existing_settings_wizard() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    let _first_events = runtime.auto_launch_scheduler_request_events_for_project(
        &repo,
        3165,
        LinkedIssueKind::Spec,
    );
    let first_wizard_id = runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("first settings wizard")
        .wizard_id
        .clone();

    let second_events = runtime.auto_launch_scheduler_request_events_for_project(
        &repo,
        3166,
        LinkedIssueKind::Spec,
    );

    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .as_ref()
            .expect("existing settings wizard")
            .wizard_id,
        first_wizard_id,
        "additional auto launch requests must not replace the open settings wizard"
    );
    assert!(
        !second_events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::LaunchWizardState { .. })),
        "additional auto launch requests must not open another settings wizard"
    );
}

/// "Launch now" on a task: a start by hand of the queue's own work.
fn launch_now(issue_number: u64) -> FrontendEvent {
    FrontendEvent::StartByHand {
        ask: gwt::start_by_hand::StartByHandAsk {
            target: gwt::start_by_hand::StartByHandTarget::Task,
            issue_number: Some(issue_number),
            request: String::new(),
            tool: None,
            branch: None,
            docker: false,
            from_queue: true,
        },
    }
}

#[test]
fn app_runtime_scheduler_launch_now_ignores_auto_max_active_setting() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        enabled: true,
        max_active_agents: 1,
        priority_order: Vec::new(),
        launch_profile: None,
        ..gwt::SchedulerPrefs::default()
    };
    gwt::save_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), &prefs)
        .expect("save Issues prefs");

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event("client-1".to_string(), launch_now(3165));

    assert!(
        events.iter().any(|event| matches!(&event.event,
            BackendEvent::LaunchWizardState { wizard: Some(view) } if view.one_go)),
        "{events:?}"
    );
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_some(),
        "manual Issues launch should not be capped by max_active_agents"
    );
}

/// github-api-budget FR-006 / FR-007: every page hears once that GitHub's limit
/// is reached and when it resets, once that it is over, and Launch Now says so.
#[test]
fn a_github_limit_reaches_every_page_once_and_answers_launch_now() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let ledger = gwt_core::github_budget::BudgetLedger::global();
    let status = || {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut status = gwt::SchedulerState::new(Default::default()).status_view();
        status.github_budget = Some(gwt_core::github_budget::status_by_resource(
            &ledger.snapshot(now),
            &Default::default(),
            now,
        ));
        Box::new(status)
    };
    let limits = |events: &[OutboundEvent]| -> Vec<Option<_>> {
        events
            .iter()
            .filter_map(|event| match (&event.target, &event.event) {
                (DispatchTarget::Hub, BackendEvent::HubState { hub }) => {
                    Some(hub.github_limit.clone())
                }
                _ => None,
            })
            .collect()
    };
    // Settle the unrelated first Hub update.
    runtime.scheduler_daemon_status_events(&repo, status());
    assert!(limits(&runtime.scheduler_daemon_status_events(&repo, status())).is_empty());

    let now = gwt_core::timestamp::UtcTimestamp::now();
    ledger.record_block(
        &gwt_core::github_quota::RateLimitBlock {
            resource: "graphql".to_string(),
            limit: 5000,
            remaining: 0,
            reset_at: now + time::Duration::minutes(30),
        },
        now,
    );
    let refusal = ledger.refusal(now).expect("a refusal in force");
    let before = status();
    let told = runtime.scheduler_daemon_status_events(&repo, before.clone());
    assert_eq!(limits(&told), [Some(refusal)]);
    assert!(limits(&runtime.scheduler_daemon_status_events(&repo, before)).is_empty());

    let events = runtime.handle_frontend_event("client-1".to_string(), launch_now(3165));
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "warn" && message.contains("request limit is reached")
    )));

    fs::remove_dir_all(ledger.dir()).expect("GitHub answers again");
    let over = runtime.scheduler_daemon_status_events(&repo, status());
    assert_eq!(limits(&over), [None]);
}

/// github-api-budget FR-012: every page hears once that the person has to sign
/// in to GitHub again, and once that it is over. The daemon's tick is enough.
#[test]
fn an_ended_github_sign_in_reaches_every_page_once() {
    use gwt_core::github_sign_in::{accepted, record, SignInProblem};
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let ledger = gwt_core::github_budget::BudgetLedger::global();
    let mut tick = || -> Vec<Option<SignInProblem>> {
        runtime
            .retry_pm_wake_for_cached_inbox_events(&repo)
            .into_iter()
            .filter_map(|event| match (event.target, event.event) {
                (DispatchTarget::Hub, BackendEvent::HubState { hub }) => Some(hub.github_sign_in),
                _ => None,
            })
            .collect()
    };
    assert!(tick().is_empty());
    record(&ledger, Some(SignInProblem::SignedOut));
    assert_eq!(tick(), [Some(SignInProblem::SignedOut)]);
    assert!(tick().is_empty());
    accepted(&ledger);
    assert_eq!(tick(), [None]);
}

/// github-identity-separation FR-053: the projects that write with the App
/// hear once why it stopped, and once that it writes again.
#[test]
fn a_stopped_github_app_reaches_every_page_once() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let path = gwt::github_apps::ledger_path();
    fs::create_dir_all(path.parent().expect("parent")).expect("create state folder");
    // `written` stands for a later moment than the writes before it.
    let write = |used: bool, stop: serde_json::Value, written: u64| {
        let mut ledger =
            serde_json::to_value(gwt::github_apps::AppLedger::default()).expect("json");
        ledger["apps"] = serde_json::json!([{
            "record_id": "r", "account": "octo", "repository": "octo/tool", "proposed_name": "gwt-octo",
            "app": { "app_id": 77, "name": "gwt-octo", "slug": "gwt-octo", "account": "octo" },
            "key": "stored",
            "repositories": { "octo/tool": { "installed": true, "checked_at": 1 } },
            "write_stop": stop,
        }]);
        if used {
            ledger["projects"] = serde_json::json!({ "project-1": { "repository": "octo/tool" } });
        }
        fs::write(&path, serde_json::to_vec(&ledger).expect("json")).expect("write ledger");
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000 + written);
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(at))
            .expect("set the time");
    };
    let mut tick = || -> Vec<Option<gwt::github_apps::StoppedApp>> {
        runtime
            .retry_pm_wake_for_cached_inbox_events(&repo)
            .into_iter()
            .filter_map(|event| match (event.target, event.event) {
                (DispatchTarget::Hub, BackendEvent::HubState { hub }) => Some(hub.github_app_stop),
                _ => None,
            })
            .collect()
    };
    let stop = serde_json::json!({ "reason": "GitHub answered 503.", "retry_at": 1_800_000_060 });
    assert!(tick().is_empty());
    write(false, stop.clone(), 1);
    assert!(tick().is_empty(), "no project writes with it");
    write(true, stop, 2);
    assert_eq!(
        tick(),
        [Some(gwt::github_apps::StoppedApp {
            reason: "GitHub answered 503.".into(),
            retry_at: 1_800_000_060,
            projects: vec!["project-1".into()],
        })]
    );
    assert!(tick().is_empty());
    write(true, serde_json::Value::Null, 3);
    assert_eq!(tick(), [None]);
}

/// Issue #3628 AC-3/AC-6: the GUI recovery for a row whose launch is gone.
///
/// Launch Now only opens the wizard, so an operator who wanted the row back in
/// the queue *without* starting an agent had no control at all and fell back to
/// editing `issue-monitor.json` by hand. Seeded in the 2026-08-17 shape: a
/// persisted failure hold with no launch left, beside a live launch that the
/// recovery must not disturb.
#[test]
fn app_runtime_scheduler_requeue_releases_a_dead_hold_without_launching() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
            enabled: true,
            max_active_agents: 2,
            launched_issues: vec![gwt::SchedulerLaunchedIssue {
                issue_number: 3629,
                window_id: "tab-1::agent-live".to_string(),
            }],
            failed_issues: vec![gwt::SchedulerFailedIssue {
                issue_number: 3628,
                message: "an execution generation already exists for issue #3628".to_string(),
                window_id: Some("tab-1::agent-dead".to_string()),
            }],
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("save Issues prefs");

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SchedulerRequeue { issue_number: 3628 },
    );

    assert!(
        !events.is_empty(),
        "missing daemon forces the atomic GUI fallback writer"
    );
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_none(),
        "the recovery returns the row to the queue and must not start an agent"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert!(
        persisted.failed_issues.is_empty(),
        "the persisted hold must be gone: {:?}",
        persisted.failed_issues
    );
    assert_eq!(
        persisted
            .released_failures
            .iter()
            .map(|release| release.issue_number)
            .collect::<Vec<_>>(),
        vec![3628],
        "the release must be published so other processes converge on it"
    );
    assert_eq!(
        persisted.launched_issues.len(),
        1,
        "the unrelated live launch must survive the recovery"
    );

    // Aiming the recovery at the live row is refused, and the refusal changes
    // nothing — killing a running agent is the one mistake no later
    // compensation can undo.
    runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SchedulerRequeue { issue_number: 3629 },
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert_eq!(
        persisted.launched_issues.len(),
        1,
        "a refused recovery must leave the live launch bound"
    );
    assert!(
        persisted
            .released_failures
            .iter()
            .all(|release| release.issue_number != 3629),
        "a refused recovery must not publish a release"
    );
}

#[test]
fn app_runtime_scheduler_launch_now_wires_launch_feedback_to_issue_row() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
            max_active_agents: 1,
            ..Default::default()
        },
    )
    .expect("seed positive Monitor pane capacity");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
        &temp.path().join("sessions"),
        sample_agent_options(),
    );

    // One press: the place is resolved and the launch goes on by itself.
    let _events = runtime.handle_frontend_event("client-1".to_string(), launch_now(3165));
    let launch_events = resolve_one_go_launch(&mut runtime, &recorded_events);
    assert!(
        launch_events.iter().any(|event| {
            matches!(
                &event.event,
                BackendEvent::LaunchWizardState {
                    wizard: Some(wizard)
                } if wizard.launch_materialization_pending
            )
        }),
        "the start should report materialization progress before creating an agent window"
    );
    let launch_events = dispatch_launch_materialization_request(
        &mut runtime,
        &recorded_events,
        "Issues launch now materialization",
    );
    assert!(
        launch_events.iter().any(|event| {
            matches!(
                event.event,
                BackendEvent::LaunchWizardState { wizard: None }
            )
        }),
        "materialization dispatch should close the wizard and create an agent window"
    );
    assert!(
        runtime
            .pending_launch_feedback_contexts
            .values()
            .any(|context| context.scheduler_issue_number == Some(3165)),
        "manual Issues launches must report launch completion/failure back to the row"
    );
}

/// launch-wizard FR-193: the task began while the sheet was open. One press
/// shows the agent that works on it and starts no second one beside it.
#[test]
fn launch_now_shows_the_agent_that_already_works_on_the_task() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
        &temp.path().join("sessions"),
        sample_agent_options(),
    );
    runtime.handle_frontend_event("client-1".to_string(), launch_now(3165));

    let window_id = combined_window_id("tab-1", "agent-1");
    let mut session = sample_active_agent_session("tab-1", &window_id);
    session.branch_name = "work/issue-3165".to_string();
    session.window_id = window_id.clone();
    runtime.active_agent_sessions.insert(window_id, session);
    resolve_one_go_launch(&mut runtime, &recorded_events);
    dispatch_launch_materialization_request(&mut runtime, &recorded_events, "Launch now");

    assert_eq!(runtime.tabs[0].workspace.persisted().windows.len(), 1);
    assert!(runtime.pending_launch_feedback_contexts.is_empty());
    assert!(runtime.launch_wizard_for(&runtime.test_context()).is_none());
}

#[test]
fn app_runtime_agent_window_initial_state_broadcast_includes_agent_id() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode).build();

    let events = runtime
        .spawn_agent_window("tab-1", config, None)
        .expect("spawn agent window");

    let workspace = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::WorkspaceState { workspace } => Some(workspace),
            _ => None,
        })
        .expect("initial WindowRegistry broadcast");
    let tab = workspace
        .tabs
        .iter()
        .find(|tab| tab.id == "tab-1")
        .expect("tab in WindowRegistry");
    let agent_window = tab
        .workspace
        .windows
        .iter()
        .find(|window| window.preset == WindowPreset::Agent)
        .expect("agent window in WindowRegistry");

    assert_eq!(agent_window.title, "Claude Code");
    assert_eq!(agent_window.agent_id.as_deref(), Some("claude"));
}

#[test]
fn app_runtime_selected_member_keeps_its_model_when_pool_order_changes() {
    let _lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let first = gwt::agent_names::read_project_roster(&repo, &sessions)
        .unwrap()
        .members[0]
        .clone();
    let roster = gwt::agent_names::mutate_project_roster(
        &repo,
        &sessions,
        gwt::agent_names::AgentRosterAction::Add {
            model: None,
            reasoning: None,
            pm_eligible: false,
            name: None,
            agent_id: Some("codex".into()),
        },
        None,
    )
    .unwrap();
    let second = roster.members.last().unwrap();
    let mut a = pool_profile("codex");
    a.agent_member_id = Some(first.agent_member_id.clone());
    a.model = Some("gpt-5.5".into());
    let mut b = pool_profile("codex");
    b.agent_member_id = Some(second.agent_member_id.clone());
    b.model = Some("gpt-6-astra".into());
    let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .working_dir(&repo)
        .model(b.model.as_ref().unwrap())
        .build();
    // Another settings save makes A first after B's launch has selected its configuration.
    gwt::try_mutate_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), |prefs| {
        prefs.set_launch_profile_pool(vec![a.clone(), b.clone()]);
        Ok(())
    })
    .unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, _recorded) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.sessions_dir = sessions.clone();
    pin_runtime_agents(&runtime, temp.path(), &[("codex", "1.2.3")]);
    pin_config_fixture_runners(&mut config, temp.path(), &["codex"]);
    let runner = temp
        .path()
        .join("fixture-runner-bin")
        .join(if cfg!(windows) { "codex.cmd" } else { "codex" });
    #[cfg(not(windows))]
    fs::write(&runner, "#!/bin/sh\ncase \"$*\" in *--version*) printf '1.2.3\\n'; exit 0;; *'features list'*) exit 0;; esac\nprintf '%s ' \"$@\"; printf '\\n'; exec /bin/cat\n").unwrap();
    #[cfg(windows)]
    fs::write(
        &runner,
        concat!(
            "@echo off\r\n",
            "if \"%~1\"==\"--version\" (echo 1.2.3& exit /b 0)\r\n",
            ":probe\r\n",
            "if \"%~1\"==\"\" goto launch\r\n",
            "if \"%~1\"==\"--sandbox\" goto launch\r\n",
            "if \"%~1 %~2\"==\"features list\" exit /b 0\r\n",
            "shift\r\n",
            "goto probe\r\n",
            ":launch\r\n",
            "echo %*\r\nset /p value=\r\n",
        ),
    )
    .unwrap();
    config.command = runner.display().to_string();
    let canonical_profile = gwt_core::paths::gwt_config_path();
    fs::create_dir_all(canonical_profile.parent().unwrap()).unwrap();
    fs::copy(
        runtime.profile_config_path.as_ref().unwrap(),
        &canonical_profile,
    )
    .unwrap();
    let owner = Arc::new(
        owner_fixture_block_on(
            gwt::project_runtime::test_support::ProjectOwnerHarness::start(&repo),
        )
        .unwrap(),
    );
    configure_owner_fixture_start_gate(&owner);
    runtime
        .test_project_owners
        .insert(repo.clone(), owner.clone());
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;

    let mut feedback = scheduler_feedback(42);
    feedback.scheduler_issue_number = None;
    runtime
        .spawn_agent_window_with_monitor_intent(
            "tab-1",
            config,
            None,
            feedback,
            None,
            false,
            b.agent_member_id.clone(),
        )
        .unwrap();
    drain_owner_launch_fixtures(&mut runtime, &tasks);
    let remote = runtime
        .runtimes
        .values()
        .next()
        .expect("real selected-member owner launch");
    let probe =
        owner_fixture_block_on(owner.probe(&remote.owner_pane_id, remote.incarnation)).unwrap();
    let session = probe.session.as_ref().unwrap();
    assert_eq!(session.agent_member_id, b.agent_member_id);
    assert_eq!(session.model, b.model);
    // test-hygiene: allow-wall-clock-deadline Bound actual child argument output; the captured output proves which model was passed.
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bound the actual child/owner completion; output or the exact owner receipt establishes progress.
        tokio::time::timeout(Duration::from_secs(10), async {
            while !probe
                .pane
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains(&format!("--model={}", b.model.as_ref().unwrap()))
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the physical selected-member child must receive its own model");
    });
    let roster = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
        .unwrap()
        .agent_roster
        .unwrap();
    assert!(roster
        .members
        .iter()
        .find(|member| member.agent_member_id == first.agent_member_id)
        .unwrap()
        .assignment
        .is_none());
    assert!(roster
        .members
        .iter()
        .find(|member| Some(&member.agent_member_id) == b.agent_member_id.as_ref())
        .unwrap()
        .assignment
        .is_some());

    pane_control_tests::control_close(&owner, &probe);
}

#[test]
fn app_state_view_projects_agent_window_worktree_form_without_guessing_restored_windows() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    run_git(&repo, &["config", "user.name", "Test User"]);
    run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);

    let mut tab_workspace = empty_workspace_state();
    let mut ephemeral = sample_window(
        "agent-ephemeral",
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    ephemeral.title = "Codex".to_string();
    ephemeral.agent_id = Some("codex".to_string());
    let mut branch_backed = sample_window(
        "agent-branch-backed",
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    branch_backed.title = "Codex".to_string();
    branch_backed.agent_id = Some("codex".to_string());
    let mut restored = sample_window(
        "agent-restored",
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    restored.title = "Codex".to_string();
    restored.agent_id = Some("codex".to_string());
    tab_workspace
        .windows
        .extend([ephemeral, branch_backed, restored]);
    tab_workspace.next_z_index = 4;
    let tab = ProjectTabRuntime {
        id: "tab-1".to_string(),
        title: "Repo".to_string(),
        project_root: repo.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(tab_workspace),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let ephemeral_id = combined_window_id("tab-1", "agent-ephemeral");
    let branch_backed_id = combined_window_id("tab-1", "agent-branch-backed");
    let manager = gwt_git::WorktreeManager::new(&repo);
    let ephemeral_worktree = temp.path().join(".intake-ephemeral");
    manager
        .create_detached("HEAD", &ephemeral_worktree)
        .expect("create detached ephemeral worktree");
    let branch_backed_worktree = temp.path().join(".intake-branch-backed");
    manager
        .create_from_base(
            "HEAD",
            "feature/worktree-form-real",
            &branch_backed_worktree,
        )
        .expect("create branch worktree with an ephemeral-like basename");

    let mut ephemeral_session = sample_active_agent_session("tab-1", &ephemeral_id);
    ephemeral_session.branch_name = "work".to_string();
    ephemeral_session.worktree_path = ephemeral_worktree;
    runtime
        .active_agent_sessions
        .insert(ephemeral_id.clone(), ephemeral_session);

    let mut branch_backed_session = sample_active_agent_session("tab-1", &branch_backed_id);
    branch_backed_session.branch_name = "feature/worktree-form-real".to_string();
    branch_backed_session.worktree_path = branch_backed_worktree;
    runtime
        .active_agent_sessions
        .insert(branch_backed_id.clone(), branch_backed_session);

    let view = runtime.app_state_view();
    let windows = &view
        .tabs
        .iter()
        .find(|tab| tab.id == "tab-1")
        .expect("tab")
        .workspace
        .windows;
    let form = |raw_id: &str| {
        windows
            .iter()
            .find(|window| window.id == combined_window_id("tab-1", raw_id))
            .map(|window| window.worktree_form)
            .expect("projected window")
    };

    assert_eq!(form("agent-ephemeral"), gwt::WindowWorktreeForm::Ephemeral);
    assert_eq!(
        form("agent-branch-backed"),
        gwt::WindowWorktreeForm::BranchBacked,
        "a named branch worktree with an .intake-* basename must not be classified as ephemeral",
    );
    assert_eq!(
        form("agent-restored"),
        gwt::WindowWorktreeForm::Unknown,
        "restored agent windows without an active session signal must remain unknown",
    );
}

#[test]
fn app_runtime_agent_window_initial_title_uses_branch_issue_link_title() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    Cache::new(issue_cache_root(&repo))
        .write_snapshot(&sample_issue_snapshot(
            2468,
            "SPEC: Branch linked purpose",
            &[],
            "<!-- gwt-spec id=2468 version=1 -->\nSpec body",
            "2026-05-06T00:00:00Z",
        ))
        .expect("write issue cache");
    write_issue_link_store(
        &repo,
        HashMap::from([("work/20260506-1257".to_string(), 2468)]),
    );
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .branch("work/20260506-1257")
        .build();

    spawn_owner_codex_fixture(
        &mut runtime,
        "tab-1",
        config,
        Some("SPEC: Branch linked purpose"),
    );

    let tab = runtime.tab("tab-1").expect("tab");
    let agent_window = tab
        .workspace
        .persisted()
        .windows
        .iter()
        .find(|window| window.preset == WindowPreset::Agent)
        .expect("agent window");
    assert_eq!(
        agent_window.purpose_title.as_deref(),
        Some("SPEC: Branch linked purpose")
    );
    assert_eq!(agent_window.title, "Codex");
}

#[test]
fn app_runtime_agent_window_initial_title_falls_back_to_projection_owner() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    projection.owner = Some("SPEC-2008".to_string());
    projection.git_details = Some(gwt_core::workspace_projection::GitDetails {
        branch: Some("work/20260506-1257".to_string()),
        worktree_path: Some(repo.join("work/20260506-1257")),
        base_branch: Some("origin/develop".to_string()),
        pr_number: None,
        pr_state: None,
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: gwt_core::timestamp::UtcTimestamp::now(),
    });
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .branch("work/20260506-1257")
        .build();

    spawn_owner_codex_fixture(&mut runtime, "tab-1", config, Some("SPEC-2008"));

    let tab = runtime.tab("tab-1").expect("tab");
    let agent_window = tab
        .workspace
        .persisted()
        .windows
        .iter()
        .find(|window| window.preset == WindowPreset::Agent)
        .expect("agent window");
    assert_eq!(agent_window.purpose_title.as_deref(), Some("SPEC-2008"));
    assert_eq!(agent_window.title, "Codex");
}

#[test]
fn app_runtime_agent_window_initial_title_ignores_projection_owner_for_other_branch() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    projection.owner = Some("PR-2525".to_string());
    projection.git_details = Some(gwt_core::workspace_projection::GitDetails {
        branch: Some("work/old".to_string()),
        worktree_path: Some(repo.join("work-old")),
        base_branch: Some("origin/develop".to_string()),
        pr_number: Some(2525),
        pr_state: None,
        pr_url: None,
        pr_created_at: None,
        created_by_start_work: true,
        created_at: gwt_core::timestamp::UtcTimestamp::now(),
    });
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .branch("work/20260507-0714")
        .build();

    runtime
        .spawn_agent_window("tab-1", config, None)
        .expect("spawn agent window");

    let tab = runtime.tab("tab-1").expect("tab");
    let agent_window = tab
        .workspace
        .persisted()
        .windows
        .iter()
        .find(|window| window.preset == WindowPreset::Agent)
        .expect("agent window");
    assert_eq!(agent_window.purpose_title, None);
    assert_eq!(agent_window.title, "Codex");
}

#[test]
fn app_runtime_board_milestone_updates_same_session_agent_window_detail_only() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let mut tab_workspace = empty_workspace_state();
    let mut agent_one = sample_window("agent-1", WindowPreset::Agent, WindowProcessStatus::Running);
    agent_one.title = "Codex".to_string();
    agent_one.purpose_title = Some("Initial purpose".to_string());
    let mut agent_two = sample_window("agent-2", WindowPreset::Agent, WindowProcessStatus::Running);
    agent_two.title = "Claude".to_string();
    agent_two.purpose_title = Some("Other purpose".to_string());
    tab_workspace.windows.push(agent_one);
    tab_workspace.windows.push(agent_two);
    tab_workspace.next_z_index = 3;
    let tab = ProjectTabRuntime {
        id: "tab-1".to_string(),
        title: "Repo".to_string(),
        project_root: repo.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(tab_workspace),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let first_window_id = combined_window_id("tab-1", "agent-1");
    let second_window_id = combined_window_id("tab-1", "agent-2");
    runtime.active_agent_sessions.insert(
        first_window_id.clone(),
        ActiveAgentSession {
            window_id: first_window_id.clone(),
            session_id: "session-1".to_string(),
            agent_id: "codex".to_string(),
            branch_name: "work/20260506-0736".to_string(),
            display_name: "Codex".to_string(),
            worktree_path: repo.clone(),
            agent_project_root: repo.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: "tab-1".to_string(),
        },
    );
    runtime.active_agent_sessions.insert(
        second_window_id,
        ActiveAgentSession {
            window_id: combined_window_id("tab-1", "agent-2"),
            session_id: "session-2".to_string(),
            agent_id: "claude".to_string(),
            branch_name: "work/20260506-0737".to_string(),
            display_name: "Claude".to_string(),
            worktree_path: repo.clone(),
            agent_project_root: repo.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: "tab-1".to_string(),
        },
    );
    save_assigned_workspace_projection_for_test(
        &repo,
        runtime
            .active_agent_sessions
            .get(&first_window_id)
            .expect("first session"),
    )
    .expect("save projection");
    let milestone = BoardEntry::new(
        AuthorKind::Agent,
        "Codex",
        BoardEntryKind::Status,
        "Implement dynamic title sync with detailed workspace context",
        None,
        None,
        vec!["start-work".to_string()],
        vec!["SPEC-2359".to_string()],
    )
    .with_origin_session_id("session-1")
    .with_title_summary("Implement dynamic title sync");

    runtime.record_workspace_board_milestone_event("tab-1", &repo, &milestone);

    let tab = runtime.tab("tab-1").expect("tab");
    assert_eq!(
        tab.workspace
            .window("agent-1")
            .expect("agent 1")
            .dynamic_title
            .as_deref(),
        None
    );
    assert_eq!(
        tab.workspace
            .window("agent-1")
            .expect("agent 1")
            .dynamic_title_detail
            .as_deref(),
        Some("Implement dynamic title sync with detailed workspace context")
    );
    assert_eq!(
        tab.workspace
            .window("agent-2")
            .expect("agent 2")
            .dynamic_title
            .as_deref(),
        None
    );
}

/// Phase U-5 (SPEC-2359 US-38, FR-125, FR-126): a Board post that updates
/// an agent's current focus must broadcast both `WindowRegistry` (so the
/// pane detail rehydrates on WS reconnect / GUI reload), then schedule
/// `ActiveWorkProjection` (Active Work card) on the background path. Board
/// `title_summary` is legacy history metadata; the live pane title comes
/// from Workspace purpose updates.
#[test]
fn app_runtime_board_milestone_broadcasts_workspace_state_for_focus_sync() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let mut tab_workspace = empty_workspace_state();
    let mut agent = sample_window("agent-1", WindowPreset::Agent, WindowProcessStatus::Running);
    agent.title = "Codex".to_string();
    agent.purpose_title = Some("Initial purpose".to_string());
    tab_workspace.windows.push(agent);
    tab_workspace.next_z_index = 2;
    let tab = ProjectTabRuntime {
        id: "tab-1".to_string(),
        title: "Repo".to_string(),
        project_root: repo.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(tab_workspace),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = combined_window_id("tab-1", "agent-1");
    runtime.active_agent_sessions.insert(
        window_id.clone(),
        ActiveAgentSession {
            window_id: window_id.clone(),
            session_id: "session-1".to_string(),
            agent_id: "codex".to_string(),
            branch_name: "work/20260513-0343".to_string(),
            display_name: "Codex".to_string(),
            worktree_path: repo.clone(),
            agent_project_root: repo.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: "tab-1".to_string(),
        },
    );
    save_assigned_workspace_projection_for_test(
        &repo,
        runtime
            .active_agent_sessions
            .get(&window_id)
            .expect("session"),
    )
    .expect("save projection");
    let milestone = BoardEntry::new(
        AuthorKind::Agent,
        "Codex",
        BoardEntryKind::Status,
        "Implementing Phase U-5 Board path title sync hardening",
        None,
        None,
        vec!["start-work".to_string()],
        vec!["SPEC-2359".to_string()],
    )
    .with_origin_session_id("session-1")
    .with_title_summary("Implementing Phase U-5");

    let events = runtime.record_workspace_board_milestone_event("tab-1", &repo, &milestone);

    assert!(
            events
                .iter()
                .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })),
            "expected WindowRegistry broadcast from Board path so pane heading refreshes on reconnect: {events:?}"
        );
    assert!(events
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::ActiveWorkProjection { .. })));
    let projection = wait_for_active_work_projection(&mut runtime);
    assert_eq!(projection.active_agents, 1);
}

/// Issue #5043 AC-2 / AC-4: Launch Now evaluates the actual owner branch.
#[test]
fn app_runtime_scheduler_launch_now_uses_owner_delivery_prompt() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    run_git(&repo, &["branch", "work/issue-3165", "origin/develop"]);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.handle_frontend_event("client-1".to_string(), launch_now(3165));
    let equal = &runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("equal branch launch wizard")
        .wizard
        .initial_prompt;
    assert!(equal.contains("against origin/develop"), "{equal}");
    assert!(
        equal.contains("certify Issue #3165 with issue.settle, and finish"),
        "{equal}"
    );

    run_git(&repo, &["switch", "work/issue-3165"]);
    fs::write(repo.join("fix.rs"), "fn fixed() {}\n").expect("write source");
    run_git(&repo, &["add", "fix.rs"]);
    run_git(&repo, &["commit", "-qm", "undelivered fix"]);
    run_git(&repo, &["switch", "develop"]);
    // issue-window-sole-work-surface FR-072: the note goes with the start, once.
    assert!(!equal.contains("The user left the note"), "{equal}");
    gwt::start_note::save(
        &repo,
        3165,
        "Keep the old shortcut.",
        gwt_core::timestamp::UtcTimestamp::MIN,
    )
    .unwrap();
    runtime.take_launch_wizard(&runtime.test_context());
    runtime.handle_frontend_event("client-1".to_string(), launch_now(3165));
    let ahead = &runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("ahead branch launch wizard")
        .wizard;
    assert!(ahead.start_note.is_empty(), "the prompt carries it already");
    let ahead = &ahead.initial_prompt;
    assert_eq!(
        ahead.matches("Keep the old shortcut.").count(),
        1,
        "{ahead}"
    );
    assert!(
        ahead.contains("verify.run, a pull request, and its merge into develop"),
        "{ahead}"
    );
    assert!(
        !ahead.contains("certify Issue #3165 with issue.settle"),
        "{ahead}"
    );

    // launch-wizard FR-193: the prompt speaks of the branch the person chose.
    run_git(&repo, &["branch", "feature/kept", "origin/develop"]);
    runtime.take_launch_wizard(&runtime.test_context());
    let FrontendEvent::StartByHand { mut ask } = launch_now(3165) else {
        unreachable!()
    };
    ask.branch = Some("feature/kept".into());
    runtime.handle_frontend_event("client-1".to_string(), FrontendEvent::StartByHand { ask });
    let chosen = &runtime
        .project_state(&runtime.test_context())
        .expect("test project state")
        .launch_wizard
        .as_ref()
        .expect("chosen branch launch wizard")
        .wizard
        .initial_prompt;
    assert!(
        chosen.contains("certify Issue #3165 with issue.settle"),
        "{chosen}"
    );
}

/// Issue #7728 AC-1/AC-2: one project stop/start halts and resumes Issue
/// Monitor assignment and the PM patrol together, from the Hub or the Project.
#[test]
fn app_runtime_project_autonomy_stops_and_starts_monitor_and_pm_together() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let roots = [temp.path().join("first"), temp.path().join("other")];
    for root in &roots {
        fs::create_dir_all(root).unwrap();
        init_repo_with_initial_commit(root);
        gwt::save_scheduler_prefs(
            &gwt::scheduler_prefs_path_for_repo_path(root),
            &gwt::SchedulerPrefs {
                launch_profiles: vec![codex_scheduler_launch_profile()],
                ..Default::default()
            },
        )
        .unwrap();
    }
    let tabs = roots
        .iter()
        .zip(["first", "other"])
        .map(|(root, id)| sample_project_tab(id, id, root.clone(), ProjectKind::Git, &[]))
        .collect();
    let mut runtime = sample_runtime(temp.path(), tabs, Some("first"));
    let paused = |root: &std::path::Path| {
        gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(root))
            .expect("PM prefs")
            .settings
            .paused
    };
    let autonomy = |runtime: &AppRuntime, key: &str| {
        runtime
            .hub_state_view()
            .projects
            .into_iter()
            .find(|project| project.project_key == key)
            .and_then(|project| project.autonomy)
            .expect("hub reports project autonomy")
    };
    let other = runtime.project_context("other").unwrap();
    let other_key = other.project_key.to_string();
    assert!(!autonomy(&runtime, &other_key).pm_paused);

    // The Hub stops the named Project: the PM patrol pauses with assignment.
    let events = runtime.handle_frontend_event_in_scope(
        "hub-client".into(),
        FrontendEvent::SetProjectAutonomy {
            automatic: false,
            force_stop: None,
            now: false,
            project_key: Some(other_key.clone()),
            running: false,
        },
        &ClientScope::Hub,
    );
    assert!(paused(&roots[1]), "project stop pauses the PM patrol");
    assert!(!paused(&roots[0]), "other projects are untouched");
    assert!(autonomy(&runtime, &other_key).pm_paused);
    assert!(
        events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::HubState { .. })),
        "the Hub list refreshes after a stop"
    );

    // A Project connection cannot steer another Project.
    let first = runtime.project_context("first").unwrap();
    runtime.handle_frontend_event_in_scope(
        "first-client".into(),
        FrontendEvent::SetProjectAutonomy {
            automatic: false,
            force_stop: None,
            now: false,
            project_key: Some(other_key.clone()),
            running: true,
        },
        &ClientScope::Project(first.project_key.clone()),
    );
    assert!(paused(&roots[1]), "a foreign start is refused");

    // Settings starts its own Project through the same operation.
    runtime.handle_frontend_event_in_scope(
        "other-client".into(),
        FrontendEvent::SetProjectAutonomy {
            automatic: false,
            force_stop: None,
            now: false,
            project_key: None,
            running: true,
        },
        &ClientScope::Project(other.project_key.clone()),
    );
    assert!(!paused(&roots[1]), "project start resumes the PM patrol");
}

/// issue-monitor-autonomous-mode FR-066: a control the daemon rejects is still
/// answered with a status, the last one gwt read, so the pressed switch ends its
/// wait. Nothing is answered by it before gwt read one.
#[test]
fn a_rejected_control_answers_with_the_last_status() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.test_context();
    let reject = |runtime: &mut AppRuntime| {
        runtime.scheduler_authorizing_control_result_events(
            &context,
            "client-1",
            Err(gwt::runtime_daemon_events::SchedulerControlPublishError::RecoveryBlocked),
            "autonomous-mode",
            |_| panic!("a rejected control has no local fallback"),
        )
    };
    let statuses = |events: &[OutboundEvent]| {
        events
            .iter()
            .filter_map(|event| match &event.event {
                BackendEvent::SchedulerStatus { status } => {
                    Some((status.enabled, status.active_count))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(statuses(&reject(&mut runtime)).is_empty());

    let mut status = gwt::SchedulerState::new(gwt::SchedulerConfig::default()).status_view();
    status.enabled = true;
    status.active_count = 2;
    runtime.scheduler_daemon_status_events(&repo, Box::new(status));
    let events = reject(&mut runtime);
    assert!(events
        .iter()
        .any(|event| matches!(&event.event, BackendEvent::SchedulerToast { level, .. } if level == "error")));
    assert_eq!(statuses(&events), [(true, 2)]);
}

/// Issue #7728 and first-run-setup FR-041: a start that cannot assign work yet
/// (no account) says so and keeps the PM patrol stopped (fail closed).
#[test]
fn app_runtime_project_autonomy_start_without_an_account_keeps_pm_stopped() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs::default(),
    )
    .unwrap();
    gwt::pm_registry::set_pm_paused(&repo, true).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetProjectAutonomy {
            automatic: false,
            force_stop: None,
            now: false,
            project_key: None,
            running: true,
        },
    );
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::ProjectStartRefused { message, needs_account: true }
            if message.starts_with("No account on this computer")
    )));
    // The list on Home waits for an answer to the press too.
    assert!(events
        .iter()
        .any(|event| matches!(&event.event, BackendEvent::HubState { .. })));
    assert!(
        gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(&repo))
            .unwrap()
            .settings
            .paused,
        "the PM stays stopped until assignment can start"
    );
}

#[test]
fn app_runtime_project_autonomy_force_stop_checks_deadline_and_target() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut prefs = gwt::SchedulerPrefs {
        enabled: true,
        launched_issues: vec![gwt::SchedulerLaunchedIssue {
            issue_number: 42,
            window_id: "tab-1::agent-live".into(),
        }],
        ..Default::default()
    };
    let mut monitor = gwt::SchedulerState::with_prefs(Default::default(), prefs);
    monitor.begin_project_drain().unwrap();
    prefs = monitor.prefs();
    gwt::pm_registry::set_pm_paused(&repo, true).unwrap();
    gwt::save_scheduler_prefs(&path, &prefs).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let run_worker = |runtime: &AppRuntime, before_completion: &dyn Fn()| {
        let task = tasks.lock().unwrap().pop().expect("off-thread force stop");
        task();
        let event = recorded.lock().unwrap().pop().unwrap();
        assert!(matches!(event, UserEvent::ProjectCompletion { .. }));
        let Some(UserEvent::ProjectForceStopComplete {
            project_root,
            client_id,
            revision,
            error,
            status,
        }) = runtime.accept_project_completion(event)
        else {
            panic!("expected a current project completion");
        };
        before_completion();
        runtime.project_force_stop_complete_events(
            &project_root,
            client_id,
            revision,
            error,
            status,
        )
    };
    let autonomy = runtime
        .hub_state_view()
        .projects
        .remove(0)
        .autonomy
        .unwrap();
    let drain = autonomy.drain.unwrap();
    assert_eq!(drain.targets[0].issue_number, 42);
    let request = |deadline_ms, window_id: &str| {
        serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "set_project_autonomy", "running": false,
            "force_stop": { "deadline_ms": deadline_ms, "target": {
                "issue_number": 42, "window_id": window_id, "claim_id": null, "delivery_id": null
            }}
        }))
        .unwrap()
    };
    let active = || {
        !gwt::load_scheduler_prefs(&path)
            .unwrap()
            .launched_issues
            .is_empty()
    };
    runtime.handle_frontend_event(
        "client".into(),
        request(drain.deadline_ms, "tab-1::agent-live"),
    );
    assert!(run_worker(&runtime, &|| {})
        .iter()
        .any(|e| matches!(e.event, BackendEvent::SchedulerToast { .. })));
    assert!(active(), "no force stop before the deadline");
    prefs.stop_deadline_ms = Some(1);
    gwt::save_scheduler_prefs(&path, &prefs).unwrap();
    runtime.handle_frontend_event("client".into(), request(1, "tab-1::agent-stale"));
    assert!(run_worker(&runtime, &|| {})
        .iter()
        .any(|e| matches!(e.event, BackendEvent::SchedulerToast { .. })));
    assert!(active(), "a stale window must not release its replacement");
    let mut hub_request = request(1, "tab-1::agent-live");
    assert!(!crate::hub_frontend_event_allowed(&hub_request));
    if let FrontendEvent::SetProjectAutonomy { project_key, .. } = &mut hub_request {
        *project_key = Some(
            runtime
                .project_context("tab-1")
                .unwrap()
                .project_key
                .to_string(),
        );
    }
    assert!(crate::hub_frontend_event_allowed(&hub_request));
    runtime.handle_frontend_event_in_scope("client".into(), hub_request, &ClientScope::Hub);
    assert!(
        active(),
        "dispatch must return before the worker mutates prefs"
    );
    // A control arriving after the worker read requires a new read, never
    // another stop. Repeating the stop would now fail its target check.
    let stale = run_worker(&runtime, &|| runtime.invalidate_scheduler_list(&repo));
    assert!(!active(), "the confirmed overdue launch is released");
    assert!(
        stale.is_empty(),
        "discard a snapshot superseded by a control"
    );
    let mut newer = monitor.status_view();
    newer.enabled = true;
    newer.active_count = 0;
    newer.drain = None;
    let events = run_worker(&runtime, &|| {
        runtime.remember_scheduler_status(Some(&repo), &newer)
    });
    assert!(!events
        .iter()
        .any(|e| matches!(e.event, BackendEvent::SchedulerToast { .. })));
    assert!(events
        .iter()
        .any(|e| matches!(e.event, BackendEvent::HubState { .. })));
    assert!(events.iter().any(
        |e| matches!(&e.event, BackendEvent::SchedulerStatus { status } if **status == newer)
    ));
    assert!(
        runtime.hub_state_view().projects[0]
            .autonomy
            .as_ref()
            .unwrap()
            .monitor_enabled,
        "the newer status still owns the Hub"
    );

    // Run a second, independent drain. A capacity sample published after the
    // stop worker reads prefs still carries the pre-stop count and target.
    gwt::save_scheduler_prefs(&path, &prefs).unwrap();
    let draining = gwt::SchedulerState::with_prefs(Default::default(), prefs).status_view();
    assert!(draining.drain.is_some());
    runtime.remember_scheduler_status(Some(&repo), &draining);
    runtime.handle_frontend_event("client".into(), request(1, "tab-1::agent-live"));
    let (context, revision, _) = runtime.capacity_observation_contexts().pop().unwrap();
    let mut measured = draining;
    measured.agent_capacity.reason = "new capacity sample".into();
    let update = gwt::agent_capacity::CapacityUpdate::from_status(&measured);
    let events = run_worker(&runtime, &|| {
        assert_eq!(
            runtime
                .scheduler_capacity_changed_events(&context, revision, update.clone())
                .len(),
            1
        );
    });
    assert!(!active());
    assert!(tasks.lock().unwrap().is_empty(), "no second stop or retry");
    assert!(!events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::SchedulerToast { .. })));
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerStatus { status }
            if status.active_count == 0 && status.drain.is_none()
                && status.agent_capacity == measured.agent_capacity
    )));
    let hub = runtime.hub_state_view();
    let autonomy = hub.projects[0].autonomy.as_ref().unwrap();
    assert_eq!(autonomy.active_agents, 0);
    assert!(autonomy.drain.is_none());
}

#[test]
fn issue8890_idle_project_stop_reaches_hub_when_daemon_confirms_it() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    for project_refresh_first in [false, true] {
        let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let mut monitor = test_monitor(gwt::SchedulerConfig {
            enabled: true,
            ..Default::default()
        });
        let hub_autonomy = |events: &[OutboundEvent]| {
            events
                .iter()
                .find_map(|event| match (&event.target, &event.event) {
                    (DispatchTarget::Hub, BackendEvent::HubState { hub }) => {
                        hub.projects[0].autonomy.clone()
                    }
                    _ => None,
                })
        };
        // A successful daemon publication returns before its status frame arrives.
        runtime.scheduler_daemon_status_events(&repo, Box::new(monitor.status_view()));
        gwt::pm_registry::set_pm_paused(&repo, true).unwrap();
        let interim = hub_autonomy(&[runtime.hub_state_broadcast()]).unwrap();
        assert!(interim.monitor_enabled && interim.pm_paused);
        assert_eq!(interim.active_agents, 0);
        assert!(interim.drain.is_none());

        monitor.begin_project_drain().unwrap();
        let status = monitor.status_view();
        assert_eq!(status.state, "disabled");
        assert_eq!(status.active_count, 0);
        assert!(status.drain.is_none());
        if project_refresh_first {
            // A Project-only reply can refresh the cache without notifying the Hub.
            runtime.remember_scheduler_status(Some(&repo), &status);
        }
        let events = runtime.scheduler_daemon_status_events(&repo, Box::new(status.clone()));
        let stopped = hub_autonomy(&events).expect("Hub never received the idle Stop confirmation");
        assert!(!stopped.monitor_enabled && stopped.pm_paused);
        assert_eq!(stopped.active_agents, 0);
        assert!(stopped.drain.is_none());
        let repeat = runtime.scheduler_daemon_status_events(&repo, Box::new(status.clone()));
        assert!(
            hub_autonomy(&repeat).is_none(),
            "unchanged ticks must stay quiet"
        );
        // project-list-screen FR-011: the row counts what waits for its turn.
        assert_eq!(stopped.queued_tasks, Some(0));
        let longer = gwt::SchedulerStatusView {
            queue_len: 3,
            ..status
        };
        let events = runtime.scheduler_daemon_status_events(&repo, Box::new(longer.clone()));
        assert_eq!(hub_autonomy(&events).unwrap().queued_tasks, Some(3));
        // What works now is counted while the project runs, too: a task that a
        // person started, or one that ended, changes that number alone.
        let running = gwt::SchedulerStatusView {
            enabled: true,
            ..longer
        };
        runtime.scheduler_daemon_status_events(&repo, Box::new(running.clone()));
        let busier = gwt::SchedulerStatusView {
            active_count: running.active_count + 1,
            ..running
        };
        let events = runtime.scheduler_daemon_status_events(&repo, Box::new(busier.clone()));
        assert_eq!(hub_autonomy(&events).unwrap().active_agents, 1);
        let repeat = runtime.scheduler_daemon_status_events(&repo, Box::new(busier));
        assert!(hub_autonomy(&repeat).is_none());
    }
}

fn issue8903_busy_project() -> gwt::SchedulerPrefs {
    gwt::SchedulerPrefs {
        enabled: true,
        launched_issues: vec![gwt::SchedulerLaunchedIssue {
            issue_number: 42,
            window_id: "tab-1::agent-1".into(),
        }],
        ..Default::default()
    }
}

#[track_caller]
fn assert_issue8903_hub_stop(events: &[OutboundEvent], remaining: u32) {
    let mut updates = events
        .iter()
        .filter_map(|event| match (&event.target, &event.event) {
            (DispatchTarget::Hub, BackendEvent::HubState { hub }) => Some(&hub.projects[0]),
            _ => None,
        });
    let project = updates.next().expect("missing Hub stop transition");
    assert!(updates.next().is_none(), "duplicate Hub stop transition");
    let view = project.autonomy.as_ref().unwrap();
    assert!(!view.monitor_enabled && view.pm_paused);
    assert_eq!(view.active_agents, remaining);
    assert_eq!(view.drain.is_some(), remaining > 0);
}

fn issue8903_after_owner_close(
    root: &Path,
    cleanup: bool,
) -> (
    AppRuntime,
    Arc<Mutex<Vec<UserEvent>>>,
    BlockingTestTaskQueue,
) {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&path, &issue8903_busy_project()).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(root, vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").unwrap();
    let pending = runtime.set_project_autonomy_events(&context, "hub".into(), false, false, None);
    assert_issue8903_hub_stop(&pending, 1);
    if cleanup {
        // An unrelated outstanding release makes the disabled tick run its
        // cleanup-only commit instead of returning immediately.
        let mut prefs = gwt::load_scheduler_prefs(&path).unwrap();
        prefs
            .pending_effects
            .push(gwt::PendingSchedulerEffect::prepared(
                "release:41",
                prefs.effect_authority_epoch,
                gwt::SchedulerEffectPayload::ReleaseClaim {
                    issue_number: 41,
                    claim_id: "claim-41".into(),
                    owner: "host/session".into(),
                },
            ));
        gwt::save_scheduler_prefs(&path, &prefs).unwrap();
    }
    gwt::project_runtime::test_support::close_bound_monitor_launch(
        &repo,
        "tab-1::agent-1",
        scheduler_feedback(42),
    )
    .unwrap();
    let disk = gwt::SchedulerState::with_prefs(
        Default::default(),
        gwt::load_scheduler_prefs(&path).unwrap(),
    );
    assert_eq!(disk.active_count(), 0);
    assert_eq!(
        runtime.hub_state_view().projects[0]
            .autonomy
            .as_ref()
            .unwrap()
            .active_agents,
        1
    );
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    recorded.lock().unwrap().clear();
    (runtime, recorded, tasks)
}

#[test]
fn issue8903_scheduled_tick_observes_owner_close_without_daemon() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for cleanup in [false, true] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (mut runtime, recorded, tasks) = issue8903_after_owner_close(temp.path(), cleanup);
        let confirmation_tick = usize::from(cleanup);
        for tick in 0..=confirmation_tick + 1 {
            runtime.scheduler_scheduled_tick_events();
            let (root, path, now, outcome) = run_scheduled_scan_to_completion(&tasks, &recorded);
            assert!(outcome.is_ok(), "{outcome:?}");
            if tick == 0 {
                assert_eq!(
                    matches!(outcome, Ok(ScheduledSchedulerScanOutcome::Applied(_))),
                    cleanup
                );
            }
            assert!(runtime
                .scheduler_scheduled_scan_complete_events(&root, &path, &now, outcome)
                .is_empty());
            let task = tasks.lock().unwrap().remove(0);
            task();
            let event = recorded.lock().unwrap().pop().unwrap();
            let Some(UserEvent::SchedulerScheduledScanPrepared(prepared)) =
                runtime.accept_project_completion(event)
            else {
                panic!("missing scan projection")
            };
            if cleanup && tick == 0 {
                // A control after the worker read invalidates that observation.
                runtime.invalidate_scheduler_list(&root);
            }
            let events = runtime.scheduler_scheduled_scan_prepared_events(*prepared);
            if tick == confirmation_tick {
                assert_issue8903_hub_stop(&events, 0);
            } else {
                assert!(!events
                    .iter()
                    .any(|event| matches!(event.event, BackendEvent::HubState { .. })));
            }
        }
    }
}

#[test]
fn issue8903_list_observes_owner_close_without_daemon() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, recorded, tasks) = issue8903_after_owner_close(temp.path(), false);
    runtime.list_scheduler_events_with_reader(
        &runtime.test_context(),
        "project",
        gwt::daemon_publisher::read_scheduler_status,
    );
    let task = tasks.lock().unwrap().remove(0);
    task();
    let event = recorded.lock().unwrap().pop().unwrap();
    let Some(UserEvent::SchedulerListPrepared(prepared)) = runtime.accept_project_completion(event)
    else {
        panic!("missing list projection")
    };
    let events = runtime.scheduler_list_prepared_events(*prepared);
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::SchedulerStatus { status } if !status.enabled && status.active_count == 0)));
    assert_issue8903_hub_stop(&events, 0);
}

#[test]
fn issue8903_daemon_reports_pending_then_stopped_once_per_transition() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let mut monitor = gwt::SchedulerState::with_prefs(Default::default(), issue8903_busy_project());
    runtime.scheduler_daemon_status_events(&repo, Box::new(monitor.status_view()));
    gwt::pm_registry::set_pm_paused(&repo, true).unwrap();
    monitor.begin_project_drain().unwrap();
    let mut receive = |monitor: &gwt::SchedulerState, remaining| {
        let events = runtime.scheduler_daemon_status_events(&repo, Box::new(monitor.status_view()));
        assert_issue8903_hub_stop(&events, remaining);
        let repeat = runtime.scheduler_daemon_status_events(&repo, Box::new(monitor.status_view()));
        assert!(!repeat
            .iter()
            .any(|event| matches!(event.event, BackendEvent::HubState { .. })));
    };
    receive(&monitor, 1);
    let target = monitor.project_drain().unwrap().targets.remove(0);
    assert_eq!(monitor.requeue_exact_window(&target), Some(42));
    receive(&monitor, 0);
}

/// Issue #4777 AC-DKS1 to AC-DKS3: a Docker change carries only the value that
/// changed, so a screen that shows an old value cannot put it back.
#[test]
fn a_project_docker_change_keeps_the_value_it_does_not_name() {
    use gwt_agent::DockerLifecycleIntent::{Recreate, Restart};
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    init_repo_with_initial_commit(&root);
    let path = gwt::scheduler_prefs_path_for_repo_path(&root);
    let prefs = gwt::SchedulerPrefs {
        execution_environments: vec![gwt::ProjectExecutionEnvironment {
            environment_id: "codex".into(),
            tool: "codex".into(),
            docker_service: Some("db".into()),
            docker_lifecycle_intent: Some(Recreate),
        }],
        ..Default::default()
    };
    gwt::save_scheduler_prefs(&path, &prefs).unwrap();
    let tab = sample_project_tab("tab-a", "A", root, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-a"));
    let mut change = |docker: serde_json::Value| {
        let mut event = serde_json::json!({
            "kind": "set_project_environment_docker", "environment_id": "codex",
        });
        event
            .as_object_mut()
            .unwrap()
            .extend(docker.as_object().unwrap().clone());
        runtime.handle_frontend_event("client-1".into(), serde_json::from_value(event).unwrap());
        let saved = gwt::load_scheduler_prefs(&path).unwrap();
        let entry = saved.execution_environments[0].clone();
        (entry.docker_service, entry.docker_lifecycle_intent)
    };
    let app = || Some("app".to_string());

    assert_eq!(
        change(serde_json::json!({"docker_service": "app"})),
        (app(), Some(Recreate))
    );
    assert_eq!(
        change(serde_json::json!({"docker_lifecycle_intent": "Restart"})),
        (app(), Some(Restart))
    );
    assert_eq!(
        change(serde_json::json!({"docker_lifecycle_intent": null})),
        (app(), None)
    );
    change(serde_json::json!({"docker_lifecycle_intent": "Restart"}));
    // Clearing the service clears the lifecycle, and a late lifecycle change
    // does not bring either of them back.
    assert_eq!(
        change(serde_json::json!({"docker_service": null})),
        (None, None)
    );
    assert_eq!(
        change(serde_json::json!({"docker_lifecycle_intent": "Restart"})),
        (None, None)
    );
}

/// first-run-setup FR-041: a project that never saved a launch list starts on
/// the accounts of this computer, in their order, and opens no form.
#[test]
fn app_runtime_project_start_without_a_launch_list_uses_the_accounts() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    gwt::execution_environments::ensure_accounts(&["codex".into(), "claude".into()]).unwrap();
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let autonomy = runtime.hub_state_view().projects.remove(0).autonomy;
    assert!(autonomy.unwrap().start_notice, "the notice comes first");
    // test-hygiene: allow-wall-clock-deadline Epoch for the injected ScopedOperationClock only; the list is what is checked, not how fast it is saved.
    let start = std::time::Instant::now();
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);

    runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetProjectAutonomy {
            automatic: true,
            force_stop: None,
            now: false,
            project_key: None,
            running: true,
        },
    );

    let prefs = gwt::load_scheduler_prefs(&path).unwrap();
    let tools: Vec<_> = prefs
        .launch_profile_pool()
        .into_iter()
        .map(|profile| profile.agent_id)
        .collect();
    assert_eq!(tools, ["codex", "claude"]);
    assert!(prefs.enabled && prefs.autonomous_mode);
    assert!(runtime
        .project_state(&runtime.test_context())
        .unwrap()
        .launch_wizard
        .is_none());
}

/// first-run-setup FR-041: a computer too busy to save the launch list in time
/// says so in plain words, starts nothing, and starts at the next press.
#[test]
fn a_project_start_that_runs_out_of_time_says_what_to_do_and_starts_when_pressed_again() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    gwt::execution_environments::ensure_accounts(&["claude".into()]).unwrap();
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    // test-hygiene: allow-wall-clock-deadline Epoch for the injected ScopedOperationClock only; no wait depends on it.
    let start = std::time::Instant::now();
    let press = |runtime: &mut AppRuntime| -> Option<(String, bool)> {
        runtime
            .handle_frontend_event(
                "client-1".to_string(),
                FrontendEvent::SetProjectAutonomy {
                    automatic: true,
                    force_stop: None,
                    now: false,
                    project_key: None,
                    running: true,
                },
            )
            .into_iter()
            .find_map(|event| match event.event {
                BackendEvent::ProjectStartRefused {
                    message,
                    needs_account,
                } => Some((message, needs_account)),
                _ => None,
            })
    };

    // Every save is out of time while the clock stands an hour ahead.
    let late = start + std::time::Duration::from_secs(3600);
    let clock = gwt_core::operation_deadline::ScopedOperationClock::set(late);
    let refused = press(&mut runtime).expect("the start is refused");
    assert_eq!(
        refused,
        (
            "Repo did not start. This computer was too busy to save its settings in time. Press Start again."
                .to_string(),
            false
        )
    );
    assert!(!gwt::load_scheduler_prefs(&path).unwrap().enabled);
    drop(clock);

    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);
    assert_eq!(press(&mut runtime), None);
    assert!(gwt::load_scheduler_prefs(&path).unwrap().enabled);
}

/// The saves of a start after its launch list, and a stop, say it in plain
/// words too when their time runs out (first-run-setup FR-041).
#[test]
fn a_switch_that_runs_out_of_time_says_what_to_do() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &path,
        &gwt::SchedulerPrefs {
            launch_profiles: vec![codex_scheduler_launch_profile()],
            ..Default::default()
        },
    )
    .unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    // No daemon is running, so the save is made here, with no time for it.
    runtime.scheduler_fallback_commit_timeout = std::time::Duration::ZERO;
    for running in [true, false] {
        let events = runtime.handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SetProjectAutonomy {
                automatic: true,
                force_stop: None,
                now: false,
                project_key: None,
                running,
            },
        );
        let told: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.event {
                BackendEvent::SchedulerToast { message, level, .. } if level == "error" => {
                    Some(message.as_str())
                }
                _ => None,
            })
            .collect();
        assert!(!told.is_empty(), "running {running}");
        assert!(
            told.iter().all(|message| *message
                == "This computer was too busy to save the change in time. Try again."),
            "{told:?}"
        );
    }
    assert!(!gwt::load_scheduler_prefs(&path).unwrap().enabled);
}

/// Only a save that ran out of time is tried once more.
#[test]
fn the_launch_list_is_saved_once_more_only_when_its_time_ran_out() {
    let late = || std::io::Error::new(std::io::ErrorKind::TimedOut, "operation deadline expired");
    let tries = |answers: Vec<std::io::Result<bool>>| {
        let mut answers = answers.into_iter();
        let result = crate::app_runtime::fill_again_when_out_of_time(|| {
            answers.next().expect("no third try")
        });
        (result.ok(), answers.count())
    };
    assert_eq!(tries(vec![Err(late()), Ok(true)]), (Some(true), 0));
    assert_eq!(tries(vec![Err(late()), Err(late())]), (None, 0));
    assert_eq!(tries(vec![Ok(false), Ok(true)]), (Some(false), 1));
    let broken = std::io::Error::other("the disk is full");
    assert_eq!(tries(vec![Err(broken), Ok(true)]), (None, 1));
}

/// Issue #3200 (issue-monitor-autonomous-mode FR-172): a project from before
/// automatic work was the default is told once at Start, then runs with it. A
/// mode the user set afterwards stays as it is.
#[test]
fn app_runtime_project_start_turns_automatic_work_on_after_one_notice() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &path,
        &gwt::SchedulerPrefs {
            launch_profiles: vec![codex_scheduler_launch_profile()],
            ..Default::default()
        },
    )
    .unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let notice = |runtime: &AppRuntime| {
        let autonomy = runtime.hub_state_view().projects.remove(0).autonomy;
        autonomy.unwrap().start_notice
    };
    let mode = || {
        let prefs = gwt::load_scheduler_prefs(&path).unwrap();
        (prefs.enabled, prefs.autonomous_mode)
    };
    let set = |runtime: &mut AppRuntime, running, automatic| {
        runtime.handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SetProjectAutonomy {
                automatic,
                force_stop: None,
                now: false,
                project_key: None,
                running,
            },
        );
    };

    assert!(notice(&runtime));
    // A screen that does not know the notice starts the project as before.
    set(&mut runtime, true, false);
    assert_eq!(mode(), (true, false));
    assert!(notice(&runtime), "still not told");
    set(&mut runtime, false, false);

    set(&mut runtime, true, true);
    assert_eq!(mode(), (true, true));
    assert!(!notice(&runtime));

    runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetSchedulerAutonomousMode { enabled: false },
    );
    set(&mut runtime, false, false);
    assert!(!notice(&runtime), "told once per project");
    set(&mut runtime, true, true);
    assert_eq!(mode(), (true, false), "the user turned it off");
}
