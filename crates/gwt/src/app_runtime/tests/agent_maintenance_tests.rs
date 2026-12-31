use super::*;

fn request(action: &str) -> FrontendEvent {
    request_for("codex", action)
}

fn request_for(agent_id: &str, action: &str) -> FrontendEvent {
    serde_json::from_value(serde_json::json!({
        "kind": "maintain_supported_agent", "agent_id": agent_id, "action": action
    }))
    .expect("supported agents expose maintenance requests")
}

/// A tab whose single agent window is starting on `tool` for `name` / `issue`.
fn starting_agent_tab(tool: &str, name: &str, issue: u64) -> ProjectTabRuntime {
    let mut tab = sample_project_tab_with_window(
        "tab-1",
        "agent",
        WindowPreset::Agent,
        WindowProcessStatus::Starting,
    );
    let mut persisted = tab.workspace.persisted().clone();
    persisted.windows[0].agent_id = Some(tool.into());
    persisted.windows[0].agent_name = Some(name.into());
    persisted.windows[0].linked_issue_number = Some(issue);
    tab.workspace = WindowRegistry::from_persisted(persisted);
    tab
}

fn maintenance_reply(events: &[OutboundEvent]) -> serde_json::Value {
    events
        .iter()
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .find(|event| event["kind"] == "supported_agent_maintenance")
        .expect("maintenance response")
}

// Issue #7744 AC-1: only the target tool's users gate its maintenance.
#[test]
fn unused_tools_update_while_another_tool_is_live_and_launches_are_pending() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = starting_agent_tab("claude", "Sample Worker", 7744);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    // Launches that have not chosen a tool yet are held by the launch guard.
    runtime
        .inflight_launches
        .insert("pending".into(), ("next-agent".into(), Instant::now()));
    for (index, tool) in ["codex", "grok"].into_iter().enumerate() {
        let events = runtime.handle_frontend_event("settings".into(), request_for(tool, "update"));
        assert_eq!(maintenance_reply(&events)["pending"], true, "{tool}");
        assert_eq!(tasks.lock().unwrap().len(), index + 1, "{tool}");
        let completed = runtime.handle_supported_agent_maintenance_complete(
            super::super::agent_maintenance::AgentMaintenanceCompletion {
                results: vec![gwt::agent_maintenance::MaintenanceResult {
                    agent_id: tool.into(),
                    action: gwt::agent_maintenance::MaintenanceAction::Update,
                    before_version: Some("1.0.0".into()),
                    after_version: Some("1.0.1".into()),
                    success: true,
                    message: "Updated.".into(),
                    not_out_yet: false,
                }],
                cache: None,
                catalog: None,
            },
        );
        assert_eq!(maintenance_reply(&completed)["success"], true, "{tool}");
        assert!(!runtime.agent_maintenance.busy);
    }
}

// Issue #7744 AC-2: the refusal says what uses the tool, by its task and
// never by the name an agent was once given (work-slots FR-002).
#[test]
fn maintenance_of_a_tool_in_use_says_what_is_open_and_for_which_issue() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = starting_agent_tab("codex", "Sample Worker", 7744);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    for action in ["update", "install"] {
        let events = runtime.handle_frontend_event("settings".into(), request(action));
        let reply = maintenance_reply(&events);
        assert_eq!(reply["success"], false);
        let message = reply["message"].as_str().unwrap();
        assert!(
            message.contains("Codex") && message.contains("#7744"),
            "{message}"
        );
        assert!(!message.contains("Sample Worker"), "{message}");
    }
    assert!(tasks.lock().unwrap().is_empty());
    // An agent gwt cannot map to a catalog tool may be running any of them.
    assert!(runtime.agent_maintenance_rejection("grok").is_none());
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows[0].agent_id = Some("my-custom-agent".into());
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    assert!(runtime.agent_maintenance_rejection("grok").is_some());
}

#[test]
fn supported_agent_catalog_starts_metadata_concurrently_and_preserves_rows() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let bin = write_fixture_runners(temp.path(), &["npm"]);
    // Codex cannot return metadata until Grok has started. The existing
    // process deadline bounds a broken serial implementation; no speed assertion.
    #[cfg(unix)]
    fs::write(
        bin.join("npm"),
        r#"#!/bin/sh
base=${0%/*}
case "$2" in
  @openai/codex)
    while [ ! -f "$base/grok-started" ]; do /bin/sleep 0.1; done
    printf '"3.0.0"\n' ;;
  @xai-official/grok) : > "$base/grok-started"; printf 'fixture registry unavailable\n' >&2; exit 7 ;;
  *) printf '"1.0.0"\n' ;;
esac
"#,
    )
    .unwrap();
    #[cfg(windows)]
    fs::write(
        bin.join("npm.cmd"),
        "@echo off\r\n\
         if \"%~2\"==\"@openai/codex\" goto codex\r\n\
         if \"%~2\"==\"@xai-official/grok\" goto grok\r\n\
         echo \"1.0.0\"\r\nexit /b 0\r\n\
         :codex\r\n\
         if not exist \"%~dp0grok-started\" goto codex\r\n\
         echo \"3.0.0\"\r\nexit /b 0\r\n\
         :grok\r\ntype nul > \"%~dp0grok-started\"\r\necho fixture registry unavailable 1>&2\r\nexit /b 7\r\n",
    )
    .unwrap();
    let config_path = temp.path().join("config.toml");
    let mut settings = Settings::default();
    settings.profiles.profiles[0]
        .env_vars
        .insert("PATH".into(), bin.to_string_lossy().into_owned());
    settings.save(&config_path).unwrap();
    let options = [("claude", "2.1.0"), ("codex", "2.0.0")]
        .into_iter()
        .map(|(id, version)| gwt::AgentOption {
            id: id.into(),
            name: id.into(),
            available: true,
            installed_version: Some(version.into()),
            custom_agent: None,
        })
        .collect();
    let cache = LaunchWizardMemoryCache::load_with_agent_options(temp.path(), options);
    let BackendEvent::SupportedAgentList { agents, .. } =
        super::super::agent_maintenance::supported_agent_catalog(&cache, &config_path, temp.path())
    else {
        panic!("expected supported agent catalog");
    };
    assert_eq!(
        agents
            .iter()
            .map(|agent| agent.id.as_str())
            .collect::<Vec<_>>(),
        gwt_agent::builtin_agent_descriptors()
            .iter()
            .map(|descriptor| descriptor.command)
            .collect::<Vec<_>>()
    );
    assert_eq!(agents[0].available_version, None);
    assert!(!agents[0].update_available);
    assert!(agents[0]
        .update_check_error
        .as_deref()
        .unwrap()
        .contains("channel"));
    assert_eq!(agents[1].available_version.as_deref(), Some("3.0.0"));
    assert!(agents[1].update_available);
    assert!(agents[2]
        .update_check_error
        .as_deref()
        .unwrap()
        .contains("fixture registry unavailable"));
}

#[test]
fn maintenance_refuses_starting_agent_panes_without_scheduling_a_worker() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window(
        "tab-1",
        "agent",
        WindowPreset::Codex,
        WindowProcessStatus::Starting,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let events = runtime.handle_frontend_event("settings".into(), request("update"));
    let result = events
        .iter()
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .find(|event| event["kind"] == "supported_agent_maintenance")
        .expect("refusal response");
    assert_eq!(result["success"], false);
    assert!(result["message"].as_str().unwrap().contains("agent"));
    assert!(tasks.lock().unwrap().is_empty());
}

#[test]
fn maintenance_reserves_admission_before_the_worker_and_refuses_agent_launches() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window(
        "tab-1",
        "agent",
        WindowPreset::Codex,
        WindowProcessStatus::Stopped,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let events = runtime.handle_frontend_event("settings".into(), request("update"));
    assert!(events
        .iter()
        .any(|event| serde_json::to_value(&event.event).unwrap()["pending"] == true));
    assert_eq!(tasks.lock().unwrap().len(), 1);
    let error = runtime
        .spawn_agent_window(
            "tab-1",
            gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build(),
            None,
        )
        .unwrap_err();
    assert!(error.contains("maintenance"));
    // Issue #7744 AC-3: only the tool being replaced is held back.
    assert!(runtime
        .agent_maintenance_launch_block(Some("codex"))
        .is_some());
    assert!(runtime
        .agent_maintenance_launch_block(Some("claude"))
        .is_none());
    assert!(runtime
        .agent_maintenance_launch_block(Some("my-custom-agent"))
        .is_some());
    let legacy = runtime.start_window("tab-1", "agent", WindowPreset::Codex);
    assert!(legacy.iter().any(|event| serde_json::to_value(&event.event)
        .unwrap()
        .to_string()
        .contains("maintenance")));
    assert!(runtime.runtimes.is_empty());
}

#[test]
fn automatic_update_setting_is_saved_without_starting_maintenance() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let before_save_generation = runtime.agent_maintenance.catalog_generation;
    let old_catalog = || BackendEvent::SupportedAgentList {
        agents: Vec::new(),
        auto_update: false,
        maintenance_pending: false,
    };
    let event =
        serde_json::from_value(serde_json::json!({"kind":"set_agent_auto_update", "enabled":true}))
            .expect("auto-update request");
    runtime.handle_frontend_event("settings".into(), event);
    let settings = Settings::load_from_path(&runtime.profile_config_path().unwrap()).unwrap();
    let saved = toml::to_string(&settings).unwrap();
    assert!(saved.contains("auto_update = true"));
    assert!(!settings.agent.auto_install_deps);
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "only the refreshed Settings catalog is queued"
    );
    assert!(
        runtime.runtimes.is_empty(),
        "enabling takes effect next startup"
    );
    let delayed = runtime.handle_supported_agent_catalog_ready(
        "settings".into(),
        before_save_generation,
        old_catalog(),
    );
    assert_eq!(
        serde_json::to_value(&delayed[0].event).unwrap()["auto_update"],
        true,
        "a pre-save catalog must not overwrite a successful save"
    );
    let completed = runtime.handle_supported_agent_maintenance_complete(
        super::super::agent_maintenance::AgentMaintenanceCompletion {
            results: Vec::new(),
            cache: None,
            catalog: Some(old_catalog()),
        },
    );
    assert_eq!(
        serde_json::to_value(&completed[0].event).unwrap()["auto_update"],
        true,
        "a maintenance catalog must retain the latest successful save"
    );
    runtime.profile_config_path = Some(temp.path().to_path_buf());
    let failed = runtime.handle_frontend_event(
        "settings".into(),
        FrontendEvent::SetAgentAutoUpdate {
            agent_id: None,
            enabled: Some(false),
        },
    );
    assert!(
        failed.iter().any(|event| matches!(
            &event.event,
            BackendEvent::SupportedAgentMaintenance {
                agent_id, success: Some(false), message, ..
            } if agent_id.is_empty() && message.contains("automatic")
        )),
        "save failure must be visible in Supported Agents"
    );
}

// tools-and-accounts AC-043: one tool is chosen apart from the others.
#[test]
fn automatic_updates_are_chosen_for_one_tool_and_given_back() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let set = |runtime: &mut AppRuntime, request: serde_json::Value| {
        let mut event = serde_json::json!({"kind":"set_agent_auto_update"});
        event
            .as_object_mut()
            .unwrap()
            .extend(request.as_object().unwrap().clone());
        runtime.handle_frontend_event("settings".into(), serde_json::from_value(event).unwrap())
    };
    let saved = |runtime: &AppRuntime| {
        Settings::load_from_path(&runtime.profile_config_path().unwrap())
            .unwrap()
            .agent
    };
    let old_generation = runtime.agent_maintenance.catalog_generation;
    let old_catalog = BackendEvent::SupportedAgentList {
        agents: runtime.launch_wizard_cache.supported_agents(),
        auto_update: false,
        maintenance_pending: false,
    };
    set(&mut runtime, serde_json::json!({"enabled":true}));
    set(
        &mut runtime,
        serde_json::json!({"agent_id":"codex","enabled":false}),
    );
    assert!(saved(&runtime).auto_update);
    assert!(!saved(&runtime).updates_by_itself("codex"));
    assert!(saved(&runtime).updates_by_itself("grok"));
    assert_eq!(tasks.lock().unwrap().len(), 2, "only the catalog is read");

    // A list read before the save still shows what was saved.
    let shown = runtime.handle_supported_agent_catalog_ready(
        "settings".into(),
        old_generation,
        old_catalog,
    );
    let shown = serde_json::to_value(&shown[0].event).unwrap();
    assert_eq!(shown["auto_update"], true);
    let agent = |id: &str| {
        shown["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(agent("codex")["auto_update"], false);
    assert!(agent("codex").get("auto_update_refusal").is_none());
    assert!(agent("grok").get("auto_update").is_none());
    assert!(agent("claude")["auto_update_refusal"]
        .as_str()
        .unwrap()
        .contains("updates itself"));

    // What gwt cannot update, and what says nothing, is refused.
    for request in [
        serde_json::json!({"agent_id":"claude","enabled":true}),
        serde_json::json!({"agent_id":"zcode","enabled":false}),
        serde_json::json!({"agent_id":"nothing","enabled":true}),
        serde_json::json!({"enabled":null}),
    ] {
        let refused = set(&mut runtime, request.clone());
        assert_eq!(maintenance_reply(&refused)["success"], false, "{request}");
    }
    assert_eq!(saved(&runtime).auto_update_tools.len(), 1);

    set(
        &mut runtime,
        serde_json::json!({"agent_id":"codex","enabled":null}),
    );
    assert!(saved(&runtime).auto_update_tools.is_empty());
    assert!(saved(&runtime).updates_by_itself("codex"));
}

#[test]
fn automatic_agent_and_app_updates_are_saved_independently() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    runtime.profile_config_path = None;
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let path = runtime.profile_config_path().unwrap();
    let defaults = Settings::default();
    assert!(!defaults.agent.auto_update);
    defaults.save(&path).unwrap();

    // Opposite values expose accidental coupling in either save direction.
    for (agent_enabled, app_enabled) in [(true, false), (false, true)] {
        Settings::persist_auto_apply_updates(&path, |_| Ok(app_enabled)).unwrap();
        let saved = Settings::load_from_path(&path).unwrap();
        assert_eq!(saved.auto_apply_updates, Some(app_enabled));
        assert_eq!(saved.agent.auto_update, !agent_enabled);

        runtime.handle_frontend_event(
            "settings".into(),
            FrontendEvent::SetAgentAutoUpdate {
                agent_id: None,
                enabled: Some(agent_enabled),
            },
        );
        let saved = Settings::load_from_path(&path).unwrap();
        assert_eq!(saved.agent.auto_update, agent_enabled);
        assert_eq!(saved.auto_apply_updates, Some(app_enabled));

        // Change the app setting to match, then differ, without a no-op save.
        for app_enabled in [agent_enabled, app_enabled] {
            Settings::persist_auto_apply_updates(&path, |_| Ok(app_enabled)).unwrap();
            let saved = Settings::load_from_path(&path).unwrap();
            assert_eq!(saved.auto_apply_updates, Some(app_enabled));
            assert_eq!(saved.agent.auto_update, agent_enabled);
        }
    }
}

#[test]
fn maintenance_refuses_live_idle_waiting_pm_agents_and_pending_launches() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut tab = sample_project_tab_with_window(
        "tab-1",
        "pm",
        WindowPreset::Codex,
        WindowProcessStatus::Idle,
    );
    let mut persisted = tab.workspace.persisted().clone();
    persisted.windows[0].is_pm = true;
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let id = combined_window_id("tab-1", "pm");
    insert_test_pane_runtime(&mut runtime, &id);
    for status in [WindowProcessStatus::Idle, WindowProcessStatus::Waiting] {
        runtime.set_window_status("tab-1", "pm", status);
        assert!(
            runtime.agent_maintenance_rejection("codex").is_some(),
            "live {status:?} PM agent"
        );
        assert!(runtime.agent_maintenance_rejection("grok").is_none());
    }
    close_test_owner_runtime(&mut runtime, &id);
    runtime.set_window_status("tab-1", "pm", WindowProcessStatus::Stopped);
    assert!(runtime.agent_maintenance_rejection("codex").is_none());
    runtime.pending_startup_auto_resume_sessions.push(
        super::super::PendingStartupAutoResumeSession {
            tab_id: "tab-1".into(),
            session: gwt_agent::Session::new(
                temp.path().join("worktree"),
                "feature/restore",
                gwt_agent::AgentId::Codex,
            ),
            workspace_resume_context: None,
        },
    );
    assert!(
        runtime
            .agent_maintenance_rejection("codex")
            .is_some_and(|message| message.contains("pending")),
        "a launch already bound to the tool owns its admission"
    );
    assert!(runtime.agent_maintenance_rejection("grok").is_none());
    runtime.pending_startup_auto_resume_sessions.clear();
    runtime
        .inflight_launches
        .insert("pending".into(), ("next-agent".into(), Instant::now()));
    assert!(
        runtime.agent_maintenance_rejection("codex").is_none(),
        "a launch without a chosen tool is held by the launch guard instead"
    );
}

#[test]
fn agent_maintenance_interlock_holds_self_update_quiescence() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    runtime.agent_maintenance.busy = true;
    let (panes, _) = runtime.capture_update_quiescence_inputs();
    let blockers =
        gwt::update_drain::update_quiescence(&gwt::update_drain::UpdateQuiescenceSnapshot {
            panes,
            ..Default::default()
        });
    assert!(
        blockers.is_err(),
        "the installer process must hold self-update quiescence"
    );
}

#[test]
fn maintenance_worker_admission_failure_releases_the_launch_guard() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    runtime.blocking_tasks = BlockingTaskSpawner::failing("worker unavailable");
    let events = runtime.handle_frontend_event("settings".into(), request("install"));
    assert!(!runtime.agent_maintenance.busy);
    assert!(events
        .iter()
        .any(|event| serde_json::to_value(&event.event).unwrap()["success"] == false));
}

#[cfg(unix)]
fn startup_fixture(
    root: &Path,
    installed: Option<&str>,
    latest: &str,
    fail_update: bool,
) -> (
    AppRuntime,
    Arc<Mutex<Vec<UserEvent>>>,
    BlockingTestTaskQueue,
) {
    use std::os::unix::fs::PermissionsExt;
    let (mut runtime, events) = sample_runtime_with_events(root, Vec::new(), None);
    let bin = root.join("agent-bin");
    fs::create_dir(&bin).unwrap();
    let codex = bin.join("codex");
    if let Some(version) = installed {
        // npm keeps the package beside the command it links.
        fs::create_dir_all(bin.join("node_modules/@openai/codex")).unwrap();
        fs::write(
            &codex,
            format!("#!/bin/sh\nprintf 'codex-cli {version}\\n'\n"),
        )
        .unwrap();
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let npm = bin.join("npm");
    let install = if fail_update {
        "exit 7\n".to_string()
    } else {
        format!("printf '#!/bin/sh\\nprintf \"codex-cli {latest}\\\\n\"\\n' > \"$base/codex\"\n/bin/chmod +x \"$base/codex\"\n")
    };
    fs::write(&npm, format!("#!/bin/sh\nbase=${{0%/*}}\nprintf '%s\\n' \"$*\" >> \"$base/calls\"\nif [ \"$1\" = view ]; then\n printf '\"{latest}\"\\n'\nelse\n {install}fi\n")).unwrap();
    fs::set_permissions(&npm, fs::Permissions::from_mode(0o755)).unwrap();
    let mut settings = Settings::default();
    settings.agent.auto_update = true;
    settings.profiles.profiles[0]
        .env_vars
        .insert("PATH".into(), bin.to_string_lossy().into_owned());
    settings
        .save(&runtime.profile_config_path().unwrap())
        .unwrap();
    runtime.launch_wizard_cache =
        LaunchWizardMemoryCache::load_with_agent_options(&runtime.sessions_dir, Vec::new());
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    (runtime, events, tasks)
}

#[cfg(unix)]
fn finish_startup_worker(
    runtime: &mut AppRuntime,
    events: &Arc<Mutex<Vec<UserEvent>>>,
    tasks: &BlockingTestTaskQueue,
) -> Vec<OutboundEvent> {
    drain_queued_blocking_tasks(tasks);
    let completion = {
        let mut events = events.lock().unwrap();
        let index = events
            .iter()
            .position(|event| matches!(event, UserEvent::SupportedAgentMaintenanceComplete(_)))
            .expect("maintenance completion");
        let UserEvent::SupportedAgentMaintenanceComplete(completion) = events.remove(index) else {
            unreachable!()
        };
        completion
    };
    runtime.handle_supported_agent_maintenance_complete(*completion)
}

#[cfg(unix)]
#[test]
fn startup_updates_only_installed_supported_agents_and_refreshes_catalog_after_completion() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, events, tasks) = startup_fixture(temp.path(), Some("1.2.3"), "1.2.4", false);
    runtime.start_agent_auto_update();
    assert!(
        runtime.agent_maintenance.busy,
        "startup reserves admission before its worker"
    );
    let outbound = finish_startup_worker(&mut runtime, &events, &tasks);
    assert!(!runtime.agent_maintenance.busy);
    let calls = fs::read_to_string(temp.path().join("agent-bin/calls")).unwrap();
    let installs: Vec<_> = calls
        .lines()
        .filter(|line| line.starts_with("install"))
        .collect();
    assert_eq!(installs, ["install -g @openai/codex@1.2.4"]);
    let payload = outbound
        .iter()
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .find(|event| event["kind"] == "supported_agent_list")
        .unwrap();
    let codex = payload["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "codex")
        .unwrap();
    assert_eq!(codex["installed_version"], "codex-cli 1.2.4");
    assert_eq!(codex["up_to_date"], true);
    assert_eq!(codex["update_available"], false);
    assert_eq!(payload["auto_update"], true);
}

// Issue #7744 AC-4: startup applies the same per-tool admission.
#[cfg(unix)]
#[test]
fn startup_skips_only_the_tools_in_use() {
    for (tool_in_use, codex_updated) in [("codex", false), ("claude", true)] {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, events, tasks) =
            startup_fixture(temp.path(), Some("1.2.3"), "1.2.4", false);
        runtime
            .tabs
            .push(starting_agent_tab(tool_in_use, "Sample Worker", 7744));
        runtime.start_agent_auto_update();
        assert!(runtime.agent_maintenance.busy, "{tool_in_use}");
        assert_eq!(
            runtime
                .agent_maintenance_launch_block(Some("codex"))
                .is_some(),
            codex_updated,
            "a skipped tool stays launchable ({tool_in_use})"
        );
        assert!(runtime
            .agent_maintenance_launch_block(Some("grok"))
            .is_some());
        finish_startup_worker(&mut runtime, &events, &tasks);
        let calls = fs::read_to_string(temp.path().join("agent-bin/calls")).unwrap_or_default();
        assert_eq!(
            calls
                .lines()
                .any(|line| line.starts_with("install -g @openai/codex")),
            codex_updated,
            "{tool_in_use}: {calls}"
        );
    }
}

// tools-and-accounts AC-043: a tool's own choice wins over the one for all
// tools, and one that is left alone stays launchable.
#[cfg(unix)]
#[test]
fn startup_updates_only_the_tools_chosen_to_update_by_themselves() {
    for (all, own, updated) in [
        (true, None, true),
        (false, None, false),
        (true, Some(false), false),
        (false, Some(true), true),
    ] {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, events, tasks) =
            startup_fixture(temp.path(), Some("1.2.3"), "1.2.4", false);
        let path = runtime.profile_config_path().unwrap();
        let mut settings = Settings::load_from_path(&path).unwrap();
        settings.agent.choose_auto_update(None, Some(all));
        settings.agent.choose_auto_update(Some("codex"), own);
        settings.save(&path).unwrap();
        runtime.start_agent_auto_update();
        assert_eq!(
            runtime
                .agent_maintenance_launch_block(Some("codex"))
                .is_some(),
            updated,
            "{all} {own:?}"
        );
        assert_eq!(runtime.agent_maintenance.busy, all || updated);
        if runtime.agent_maintenance.busy {
            finish_startup_worker(&mut runtime, &events, &tasks);
        }
        let calls = fs::read_to_string(temp.path().join("agent-bin/calls")).unwrap_or_default();
        assert_eq!(
            calls.contains("install -g @openai/codex@1.2.4"),
            updated,
            "{all} {own:?}: {calls}"
        );
    }
}

// tools-and-accounts FR-041: while a tool is there in two ways the person
// decides first, so the start of gwt neither updates it nor tries to.
#[cfg(unix)]
#[test]
fn startup_leaves_a_tool_that_is_there_twice_to_the_person() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, events, tasks) = startup_fixture(temp.path(), Some("1.2.3"), "1.2.4", false);
    let (first, second) = (temp.path().join("agent-bin"), temp.path().join("other-bin"));
    fs::create_dir(&second).unwrap();
    fs::copy(first.join("codex"), second.join("codex")).unwrap();
    let path = runtime.profile_config_path().unwrap();
    let mut settings = Settings::load_from_path(&path).unwrap();
    settings.profiles.profiles[0].env_vars.insert(
        "PATH".into(),
        format!("{}:{}", first.display(), second.display()),
    );
    settings.save(&path).unwrap();
    runtime.start_agent_auto_update();
    let outbound = finish_startup_worker(&mut runtime, &events, &tasks);
    let calls = fs::read_to_string(first.join("calls")).unwrap();
    assert!(calls.contains("view"), "a newer version is there: {calls}");
    assert!(!calls.contains("install"), "{calls}");
    for event in &outbound {
        let event = serde_json::to_value(&event.event).unwrap();
        assert_ne!(event["kind"], "supported_agent_maintenance", "{event}");
    }
}

// tools-and-accounts AC-044: gwt's own copy of a version is used and left
// alone, and the installed tool is never touched.
#[cfg(unix)]
#[test]
fn a_kept_version_is_a_copy_of_its_own_and_letting_it_go_restores_the_installed_one() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, events, tasks) = startup_fixture(temp.path(), Some("1.2.3"), "1.2.4", false);
    let bin = temp.path().join("agent-bin");
    fs::write(
        bin.join("npm"),
        r#"#!/bin/sh
base=${0%/*}
printf '%s\n' "$*" >> "$base/calls"
case "$1" in
view) printf '"1.2.4"\n' ;;
install)
  if [ "$2" != --global ] || [ "$3" != --prefix ]; then exit 9; fi
  version=${6##*@}
  if [ "$version" = 0.9.0 ]; then echo 'no such version' >&2; exit 7; fi
  /bin/mkdir -p "$4/bin"
  if [ "$version" = 0.8.0 ]; then version=1.2.4; fi
  printf '#!/bin/sh\nprintf "codex-cli %s\\n"\n' "$version" > "$4/bin/codex"
  /bin/chmod +x "$4/bin/codex" ;;
esac
"#,
    )
    .unwrap();
    let installed = fs::read_to_string(bin.join("codex")).unwrap();
    let path = runtime.profile_config_path().unwrap();
    let kept = || {
        Settings::load_from_path(&path)
            .unwrap()
            .agent
            .kept_versions
            .get("codex")
            .cloned()
    };
    let keep = |runtime: &mut AppRuntime, version: Option<&str>| {
        let started = runtime.handle_frontend_event(
            "settings".into(),
            FrontendEvent::KeepAgentVersion {
                agent_id: "codex".into(),
                version: version.map(str::to_owned),
            },
        );
        assert_eq!(maintenance_reply(&started)["pending"], true);
        let finished: Vec<_> = finish_startup_worker(runtime, &events, &tasks)
            .iter()
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .collect();
        let result = finished
            .iter()
            .find(|event| event["kind"] == "supported_agent_maintenance")
            .unwrap()
            .clone();
        let list = finished
            .iter()
            .find(|event| event["kind"] == "supported_agent_list")
            .unwrap();
        let codex = list["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == "codex")
            .unwrap()
            .clone();
        (result, codex)
    };

    // One that cannot be had, does not say its version, or is not a version.
    for version in ["0.9.0", "0.8.0", "../../1.0.0", "latest"] {
        let (result, codex) = keep(&mut runtime, Some(version));
        assert_eq!(result["success"], false, "{version}: {result}");
        assert_eq!(codex["installed_version"], "codex-cli 1.2.3");
        assert_eq!(kept(), None, "{version}");
    }
    let copies = gwt_agent::kept_versions_directory("codex");
    let held = || {
        let mut names: Vec<_> = fs::read_dir(&copies)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    assert!(held().is_empty(), "a failure leaves nothing behind");

    let (result, codex) = keep(&mut runtime, Some("1.1.0"));
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(codex["kept_version"], "1.1.0");
    assert_eq!(codex["installed_version"], "codex-cli 1.1.0");
    assert_eq!(codex["update_available"], true, "only said, not done");

    // Its maker takes the version back: the copy does not need the registry.
    let npm = fs::read_to_string(bin.join("npm")).unwrap();
    fs::write(bin.join("npm"), "#!/bin/sh\nexit 7\n").unwrap();
    let (result, codex) = keep(&mut runtime, Some("1.1.0"));
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(codex["installed_version"], "codex-cli 1.1.0");
    // Going to another one then fails, and stays on this one.
    let (result, codex) = keep(&mut runtime, Some("1.0.5"));
    assert_eq!(result["success"], false);
    assert_eq!(codex["installed_version"], "codex-cli 1.1.0");
    assert_eq!(kept().as_deref(), Some("1.1.0"));
    assert_eq!(held(), ["1.1.0"]);

    // The copy does not answer just now and no other one can be had: it stays
    // as it is, since an agent may be working on it.
    let copy = copies.join("1.1.0/bin/codex");
    let answers = fs::read_to_string(&copy).unwrap();
    let silent = "#!/bin/sh\nexit 1\n";
    fs::write(&copy, silent).unwrap();
    let (result, _) = keep(&mut runtime, Some("1.1.0"));
    assert_eq!(result["success"], false);
    assert_eq!(fs::read_to_string(&copy).unwrap(), silent);
    assert_eq!(kept().as_deref(), Some("1.1.0"));
    assert_eq!(held(), ["1.1.0"]);
    // Once one can be had, it takes its place.
    fs::write(bin.join("npm"), npm).unwrap();
    let (result, _) = keep(&mut runtime, Some("1.1.0"));
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(fs::read_to_string(&copy).unwrap(), answers);
    assert_eq!(held(), ["1.1.0"]);

    // gwt stopped while a copy was on its way: what is there is not taken for
    // the version, neither before nor after a new start.
    for half in [copies.join(".new"), copies.join("1.0.7")] {
        fs::create_dir_all(half.join("bin")).unwrap();
        fs::create_dir_all(half.join("lib/node_modules/@openai")).unwrap();
        fs::write(half.join("bin/codex"), "").unwrap();
    }
    assert_eq!(kept().as_deref(), Some("1.1.0"), "saved only once it runs");
    let (result, codex) = keep(&mut runtime, Some("1.0.7"));
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(codex["installed_version"], "codex-cli 1.0.7");
    let (result, _) = keep(&mut runtime, Some("1.1.0"));
    assert_eq!(result["success"], true, "{result}");

    // Neither the start of gwt nor a press updates it.
    let calls = || fs::read_to_string(bin.join("calls")).unwrap();
    fs::write(bin.join("calls"), "").unwrap();
    runtime.start_agent_auto_update();
    if runtime.agent_maintenance.busy {
        finish_startup_worker(&mut runtime, &events, &tasks);
    }
    let refused = runtime.handle_frontend_event("settings".into(), request("update"));
    let refused = maintenance_reply(&refused);
    assert_eq!(refused["success"], false);
    assert!(refused["message"].as_str().unwrap().contains("1.1.0"));
    assert!(!calls().contains("install"), "{}", calls());

    // Another version takes its place once no agent runs the tool.
    let keep_again = |runtime: &mut AppRuntime, version: Option<&str>| {
        runtime.handle_frontend_event(
            "settings".into(),
            FrontendEvent::KeepAgentVersion {
                agent_id: "codex".into(),
                version: version.map(str::to_owned),
            },
        );
        finish_startup_worker(runtime, &events, &tasks);
    };
    runtime
        .tabs
        .push(starting_agent_tab("codex", "Fixture agent", 1));
    keep_again(&mut runtime, Some("1.0.0"));
    assert_eq!(kept().as_deref(), Some("1.0.0"));
    assert_eq!(
        held(),
        ["1.0.0", "1.1.0"],
        "an agent may still run the old one"
    );
    runtime.tabs.clear();
    keep_again(&mut runtime, None);
    assert_eq!(kept(), None);
    assert!(held().is_empty());
    assert_eq!(fs::read_to_string(bin.join("codex")).unwrap(), installed);
}

#[test]
fn a_tool_without_a_way_back_cannot_be_kept() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    for (tool, reason) in [
        ("agy", "no way"),
        ("openclaw", "Unknown"),
        ("qwen", "Unknown"),
        ("grok", "would replace"),
        ("nothing", "Unknown"),
        ("codex", "applying an update"),
    ] {
        runtime.agent_maintenance.app_update_committing = tool == "codex";
        let events = runtime.handle_frontend_event(
            "settings".into(),
            FrontendEvent::KeepAgentVersion {
                agent_id: tool.into(),
                version: Some("1.0.0".into()),
            },
        );
        let reply = maintenance_reply(&events);
        assert_eq!(reply["success"], false);
        assert!(
            reply["message"].as_str().unwrap().contains(reason),
            "{reply}"
        );
    }
    assert!(tasks.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn startup_updates_antigravity_but_never_unverified_native_routes() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, events, tasks) = startup_fixture(temp.path(), None, "1.2.4", false);
    let bin = temp.path().join("agent-bin");
    for (name, script) in [
        ("curl", "printf '{\"version\":\"1.2.0\"}'"),
        ("agy", "if [ \"$1\" = update ]; then echo update >> \"$base/native-calls\"; : > \"$base/updated\"; elif [ -f \"$base/updated\" ]; then printf '1.2.0\\n'; else printf '1.0.0\\n'; fi"),
        ("gh", "if [ \"$2\" = --version ]; then printf '1.0.0\\n'; else echo gh-mutation >> \"$base/native-calls\"; fi"),
        ("claude", "if [ \"$1\" = --version ]; then printf '1.0.0\\n'; else echo claude-mutation >> \"$base/native-calls\"; fi"),
        ("hermes", "if [ \"$1\" = --version ]; then printf '1.0.0\\n'; else echo hermes-mutation >> \"$base/native-calls\"; fi"),
    ] {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nbase=${{0%/*}}\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    runtime.start_agent_auto_update();
    let outbound = finish_startup_worker(&mut runtime, &events, &tasks);
    assert_eq!(
        fs::read_to_string(bin.join("native-calls")).unwrap().trim(),
        "update"
    );
    let results: Vec<_> = outbound
        .iter()
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .collect();
    assert!(results.iter().any(|result| result["agent_id"] == "agy"
        && result["success"] == true
        && result["after_version"] == "1.2.0"));
    assert!(!results.iter().any(|result| result["agent_id"] == "claude"
        || result["agent_id"] == "hermes"
        || result["agent_id"] == "gh"));
}

#[cfg(unix)]
#[test]
fn startup_does_not_install_missing_current_or_unknown_version_agents_and_failure_releases_guard() {
    for (installed, fail_update) in [
        (None, false),
        (Some("1.2.4"), false),
        (Some("unknown"), false),
        (Some("1.2.3"), true),
    ] {
        let temp = tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let (mut runtime, events, tasks) =
            startup_fixture(temp.path(), installed, "1.2.4", fail_update);
        runtime.start_agent_auto_update();
        let outbound = finish_startup_worker(&mut runtime, &events, &tasks);
        assert!(!runtime.agent_maintenance.busy);
        assert!(runtime.agent_maintenance_rejection("codex").is_none());
        let calls = fs::read_to_string(temp.path().join("agent-bin/calls")).unwrap_or_default();
        assert_eq!(
            calls.lines().any(|line| line.starts_with("install")),
            fail_update
        );
        if installed == Some("1.2.4") {
            assert_eq!(
                calls
                    .lines()
                    .filter(|line| line.starts_with("view @openai/codex "))
                    .count(),
                1,
                "a tool with no newer version is asked about once: {calls}"
            );
        }
        // Pages that show the tools hear that the guard is released.
        assert!(outbound.iter().any(|event| {
            let event = serde_json::to_value(&event.event).unwrap();
            event["kind"] == "supported_agent_list" && event["maintenance_pending"] == false
        }));
        if fail_update {
            assert!(outbound
                .iter()
                .any(|event| serde_json::to_value(&event.event).unwrap()["success"] == false));
        }
    }
}

#[test]
fn startup_disabled_or_unidentified_live_agent_does_not_schedule_updates() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = starting_agent_tab("my-custom-agent", "Sample Worker", 7744);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.set_window_status("tab-1", "agent", WindowProcessStatus::Stopped);
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.start_agent_auto_update();
    assert!(tasks.lock().unwrap().is_empty());
    let path = runtime.profile_config_path().unwrap();
    let mut settings = Settings::load_from_path(&path).unwrap();
    settings.agent.auto_update = true;
    settings.save(&path).unwrap();
    runtime.set_window_status("tab-1", "agent", WindowProcessStatus::Starting);
    runtime.start_agent_auto_update();
    assert!(tasks.lock().unwrap().is_empty());
    assert!(!runtime.agent_maintenance.busy);
}

#[test]
fn startup_surface_ready_preserves_pm_queue_until_maintenance_finishes() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut tab = sample_project_tab_with_window_at(
        "tab-1",
        "paused",
        temp.path().to_path_buf(),
        WindowPreset::Codex,
        WindowProcessStatus::Stopped,
    );
    tab.kind = ProjectKind::NonRepo;
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.deferred_scheduler_launches = Some(Vec::new());
    runtime.agent_maintenance.busy = true;
    assert!(!runtime.scheduler_materializer_ready());
    runtime.pending_startup_pm_tabs.push("tab-1".into());
    runtime.pending_startup_auto_resume_sessions.push(
        super::super::PendingStartupAutoResumeSession {
            tab_id: "tab-1".into(),
            session: gwt_agent::Session::new(
                temp.path().join("missing-worktree"),
                "feature/restore",
                gwt_agent::AgentId::Codex,
            ),
            workspace_resume_context: None,
        },
    );
    assert!(runtime.startup_auto_resume_ready_events().is_empty());
    assert_eq!(
        runtime.pending_startup_auto_resume_sessions.len(),
        1,
        "bootstrap and accepted-view drains must also wait for maintenance"
    );
    let immediate = runtime.handle_frontend_event(
        "canvas".into(),
        FrontendEvent::StartupAutoResumeReady {
            navigation_ms: None,
        },
    );
    assert!(immediate.is_empty());
    assert!(
        !runtime.scheduler_materializer_ready(),
        "canvas arrival cannot admit launches while maintenance defers the restore drain"
    );
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
    assert_eq!(runtime.pending_startup_auto_resume_sessions.len(), 1);
    assert!(
        runtime
            .tab("tab-1")
            .unwrap()
            .workspace
            .window("paused")
            .is_some(),
        "the paused restore placeholder must survive maintenance"
    );
    assert!(runtime.agent_maintenance.deferred_startup_ready);
    with_inline_startup_admission(&mut runtime, |runtime| {
        runtime.handle_supported_agent_maintenance_complete(
            super::super::agent_maintenance::AgentMaintenanceCompletion {
                results: Vec::new(),
                cache: None,
                catalog: None,
            },
        )
    });
    assert!(runtime.scheduler_materializer_ready());
    assert!(runtime.pending_startup_pm_tabs.is_empty());
    assert!(
        runtime.pending_startup_auto_resume_sessions.is_empty(),
        "completion replays the deferred restore drain"
    );
    assert!(!runtime.agent_maintenance.deferred_startup_ready);
}

#[test]
fn supported_agent_catalog_drops_out_of_order_snapshots_and_reconciles_pending() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let catalog = || BackendEvent::SupportedAgentList {
        agents: Vec::new(),
        auto_update: false,
        maintenance_pending: false,
    };
    runtime.spawn_supported_agent_list("settings-a".into());
    let first_client_generation = runtime.agent_maintenance.catalog_generation;
    runtime.spawn_supported_agent_list("settings-b".into());
    let current = runtime.agent_maintenance.catalog_generation;
    assert_eq!(
        runtime
            .handle_supported_agent_catalog_ready("settings-b".into(), current, catalog())
            .len(),
        1
    );
    assert_eq!(
        runtime
            .handle_supported_agent_catalog_ready(
                "settings-a".into(),
                first_client_generation,
                catalog()
            )
            .len(),
        1,
        "another client request must not invalidate the first client's reply"
    );
    runtime.handle_frontend_event("settings".into(), request("install"));
    assert!(
        runtime.agent_maintenance.catalog_generation > current,
        "reservation invalidates pre-install snapshots"
    );
    assert!(
        runtime
            .handle_supported_agent_catalog_ready("settings-b".into(), current, catalog())
            .is_empty(),
        "a pre-install catalog must not replace the maintenance snapshot"
    );
    runtime.spawn_supported_agent_list("reconnected-settings".into());
    let during_maintenance = runtime.agent_maintenance.catalog_generation;
    let pending = runtime.handle_supported_agent_catalog_ready(
        "reconnected-settings".into(),
        during_maintenance,
        catalog(),
    );
    assert_eq!(
        serde_json::to_value(&pending[0].event).unwrap()["maintenance_pending"],
        true
    );
    let complete = runtime.handle_supported_agent_maintenance_complete(
        super::super::agent_maintenance::AgentMaintenanceCompletion {
            results: Vec::new(),
            cache: None,
            catalog: Some(catalog()),
        },
    );
    assert_eq!(
        serde_json::to_value(&complete[0].event).unwrap()["maintenance_pending"],
        false
    );
    assert!(
        runtime
            .handle_supported_agent_catalog_ready(
                "reconnected-settings".into(),
                during_maintenance,
                catalog()
            )
            .is_empty(),
        "completion invalidates snapshots captured while the installer was active"
    );
}

/// The startup update has begun and has not yet said which tools it replaces.
fn begin_startup_update(runtime: &mut AppRuntime) {
    let path = runtime.profile_config_path().unwrap();
    let mut settings = Settings::default();
    settings.agent.auto_update = true;
    settings.save(&path).unwrap();
    let (spawner, _never_run) = BlockingTaskSpawner::queued();
    let original = std::mem::replace(&mut runtime.blocking_tasks, spawner);
    runtime.start_agent_auto_update();
    runtime.blocking_tasks = original;
    assert!(runtime.agent_maintenance.busy);
}

fn finish_startup_update(runtime: &mut AppRuntime) {
    with_inline_startup_admission(runtime, |runtime| {
        runtime.handle_supported_agent_maintenance_complete(
            super::super::agent_maintenance::AgentMaintenanceCompletion {
                results: Vec::new(),
                cache: None,
                catalog: None,
            },
        )
    });
}

// agent-management FR-257: a failed update lets go of its tool as well.
#[cfg(unix)]
#[test]
fn the_startup_update_tells_which_tools_it_still_replaces() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, events, tasks) = startup_fixture(temp.path(), Some("1.2.3"), "1.2.4", true);
    runtime.start_agent_auto_update();
    drain_queued_blocking_tasks(&tasks);
    let events = std::mem::take(&mut *events.lock().unwrap());
    let told: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            UserEvent::AgentUpdateTargets(tools) => Some(tools.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(told, [vec!["codex".to_string()], Vec::new()]);
    assert!(matches!(
        events.last(),
        Some(UserEvent::SupportedAgentMaintenanceComplete(_))
    ));
}

// tools-and-accounts AC-063: the same update does not fail at every start, and
// its reason is there for a page that opens later.
#[cfg(unix)]
#[test]
fn a_failed_automatic_update_is_not_tried_at_every_start() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, events, tasks) = startup_fixture(temp.path(), Some("1.2.3"), "1.2.4", true);
    let installs = || {
        let calls = fs::read_to_string(temp.path().join("agent-bin/calls")).unwrap();
        calls
            .lines()
            .filter(|line| line.starts_with("install"))
            .count()
    };
    let failure = |outbound: &[OutboundEvent]| {
        let listed = outbound
            .iter()
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .find(|event| event["kind"] == "supported_agent_list")
            .unwrap();
        let agents = listed["agents"].as_array().unwrap().clone();
        agents
            .into_iter()
            .find(|agent| agent["id"] == "codex")
            .unwrap()["update_failure"]
            .clone()
    };
    for start in 0..2 {
        runtime.start_agent_auto_update();
        let outbound = finish_startup_worker(&mut runtime, &events, &tasks);
        assert_eq!(installs(), 1, "start {start}");
        assert!(
            failure(&outbound).as_str().unwrap().contains("status 7"),
            "start {start}"
        );
    }
    // A request of the person is not put off.
    runtime.handle_frontend_event("tools".into(), request("update"));
    finish_startup_worker(&mut runtime, &events, &tasks);
    assert_eq!(installs(), 2);
}

// agent-management AC-1921-257: a saved agent waits only for its own tool.
#[test]
fn restores_wait_only_for_the_update_of_their_own_tool() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut tab = sample_project_tab_with_window_at(
        "tab-1",
        "paused",
        temp.path().to_path_buf(),
        WindowPreset::Codex,
        WindowProcessStatus::Stopped,
    );
    tab.kind = ProjectKind::NonRepo;
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    begin_startup_update(&mut runtime);
    // A restore that starts is told apart by its refusal: the worktree is gone.
    let session = |agent| {
        gwt_agent::Session::new(
            temp.path().join("missing-worktree"),
            "feature/restore",
            agent,
        )
    };
    for agent in [
        gwt_agent::AgentId::Codex,
        gwt_agent::AgentId::GrokBuild,
        gwt_agent::AgentId::ClaudeCode,
        gwt_agent::AgentId::Custom("my-agent".into()),
    ] {
        runtime.pending_startup_auto_resume_sessions.push(
            super::super::PendingStartupAutoResumeSession {
                tab_id: "tab-1".into(),
                session: session(agent),
                workspace_resume_context: None,
            },
        );
    }
    let waiting = |runtime: &AppRuntime| {
        let mut tools: Vec<_> = runtime
            .pending_startup_auto_resume_sessions
            .iter()
            .map(|pending| pending.session.agent_id.command().to_string())
            .collect();
        tools.sort();
        tools
    };
    runtime.deferred_scheduler_launches = Some(Vec::new());
    with_inline_startup_admission(&mut runtime, |runtime| {
        runtime.startup_auto_resume_ready_events()
    });
    assert_eq!(
        waiting(&runtime),
        ["codex", "grok", "my-agent"],
        "gwt never updates Claude Code, so it does not wait for the check"
    );

    with_inline_startup_admission(&mut runtime, |runtime| {
        runtime.handle_agent_update_targets(vec!["codex".into()])
    });
    assert_eq!(
        waiting(&runtime),
        ["codex", "my-agent"],
        "a command gwt does not know may run any tool, so it waits too"
    );
    assert!(runtime.agent_maintenance.busy);
    assert!(
        !runtime.scheduler_materializer_ready(),
        "a new launch may still choose the tool being updated"
    );

    // A project opened meanwhile follows the same rule.
    runtime.restore_prepared_open_project_windows(
        "tab-1",
        vec![
            super::super::PreparedProjectWindowRestore::Agent {
                window_id: "paused".into(),
                session: Box::new(session(gwt_agent::AgentId::ClaudeCode)),
                workspace_resume_context: None,
            },
            super::super::PreparedProjectWindowRestore::Process {
                window_id: "paused".into(),
                preset: WindowPreset::Codex,
            },
        ],
    );
    let context = runtime.project_context("tab-1").unwrap();
    let held = &runtime
        .project_state(&context)
        .unwrap()
        .project_views
        .deferred_restores;
    assert_eq!(held.len(), 1);
    assert!(matches!(
        held[0],
        super::super::PreparedProjectWindowRestore::Process {
            preset: WindowPreset::Codex,
            ..
        }
    ));

    with_inline_startup_admission(&mut runtime, |runtime| {
        runtime.handle_agent_update_targets(Vec::new())
    });
    assert!(
        runtime.agent_maintenance.busy,
        "it still reads the versions"
    );
    assert!(waiting(&runtime).is_empty());
    assert!(runtime.scheduler_materializer_ready());
    assert_eq!(
        runtime.agent_maintenance_launch_block(Some("my-agent")),
        None,
        "new launches go on now, and a refusal would count against their Issue"
    );

    finish_startup_update(&mut runtime);
    assert!(waiting(&runtime).is_empty());
    assert!(runtime.scheduler_materializer_ready());
}

// agent-management AC-1921-257: a PM waits only for its own tool, whether it
// goes on in a saved conversation or chooses a tool for a new one.
#[test]
fn a_pm_waits_only_for_the_update_of_its_own_tool() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (tool, registered, updated, starts) in [
        ("claude", false, "codex", "at once"),
        ("codex", false, "grok", "after the check"),
        ("codex", false, "codex", "after the update"),
        ("codex", true, "codex", "after the update"),
    ] {
        let case = format!("{tool} {registered} {updated}");
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
        let mut prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).unwrap();
        prefs.settings.launch_profile = Some(gwt::pm_registry::PmLaunchProfile {
            agent_id: tool.into(),
            ..Default::default()
        });
        gwt::pm_registry::save_pm_prefs(&prefs_path, &prefs).unwrap();
        if registered {
            let mut registration = pm_registration_fixture("pm-1", &repo);
            registration.agent_id = tool.into();
            gwt::pm_registry::try_register_pm(&prefs_path, registration, |_| false).unwrap();
        }
        let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
        let (mut runtime, events) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
        let panes = |runtime: &AppRuntime| {
            let tab = runtime.tab("tab-1").unwrap();
            tab.workspace.persisted().windows.len()
        };
        // A PM that chooses a tool chooses it once its folder is ready.
        let settle = |runtime: &mut AppRuntime| {
            if !registered && !runtime.pm_waits_for_agent_update("tab-1") {
                drain_pm_worktree_preparation(runtime, &events);
            }
        };
        begin_startup_update(&mut runtime);
        runtime.pending_startup_pm_tabs = vec!["tab-1".into()];
        runtime.continue_gui_slice();
        assert!(!runtime.gui_slice_continue_queued, "waiting must not spin");
        settle(&mut runtime);
        let at_once = starts == "at once";
        assert_eq!(panes(&runtime), usize::from(at_once), "{case}");
        assert_eq!(
            runtime.pm_waits_for_agent_update("tab-1"),
            !at_once,
            "{case}"
        );

        runtime.handle_agent_update_targets(vec![updated.into()]);
        if !at_once {
            settle(&mut runtime);
        }
        let waits = starts == "after the update";
        assert_eq!(runtime.pm_waits_for_agent_update("tab-1"), waits, "{case}");
        assert_eq!(panes(&runtime), usize::from(!waits), "{case}");
        assert!(runtime.pending_startup_pm_tabs.is_empty(), "{case}");

        finish_startup_update(&mut runtime);
        assert!(!runtime.pm_waits_for_agent_update("tab-1"), "{case}");
        if waits && !registered {
            settle(&mut runtime);
            assert_eq!(panes(&runtime), 1, "{case}");
        }
    }
}
