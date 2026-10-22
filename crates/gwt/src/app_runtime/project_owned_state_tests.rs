#[test]
fn project_owned_caches_and_pending_work_survive_other_project_reopen_and_close() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let mut runtime = sample_runtime(temp.path(), vec![
        sample_project_tab("tab-a", "A", a.clone(), ProjectKind::Git, &[]),
        sample_project_tab("tab-b", "B", b.clone(), ProjectKind::Git, &[]),
    ], Some("tab-a"));
    for (tab, root) in [("tab-a", &a), ("tab-b", &b)] {
        let context = runtime.project_context(tab).unwrap();
        let mut wizard = sample_launch_wizard_session(tab, root);
        wizard.project_context = context;
        wizard.wizard_id = format!("wizard-{tab}");
        let state = runtime.project_state_for_tab_mut(tab).unwrap();
        state.pending_launch_wizard_materializations.insert(wizard.wizard_id.clone(), wizard);
        state.issue_monitor_scheduled_scans_in_flight.insert(gwt::issue_monitor_prefs_path_for_repo_path(root));
        state.active_work_projection_payload_cache.borrow_mut().insert(tab.into(), Arc::from(tab));
        state.active_work_projection_cache.borrow_mut().insert(tab.into(), active_work_projection_from_saved(
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(root),
        ));
    }
    runtime.apply_work_merge_status(&a, HashMap::from([("merged-a".into(), chrono::Utc::now())]), HashMap::new(), HashSet::new(), HashSet::new(), None);
    let cache_a = runtime.project_state_for_tab("tab-a").unwrap().work_items_cache.clone();
    let cache_b = runtime.project_state_for_tab("tab-b").unwrap().work_items_cache.clone();
    assert!(!Arc::ptr_eq(&cache_a, &cache_b), "projects must not share a mutable parse cache");
    assert!(runtime.project_state_for_tab("tab-b").unwrap().work_merged_branches.is_empty());
    runtime.project_tab_incarnations.get_mut("tab-a").unwrap().generation += 1;
    runtime.refresh_project_state("tab-a");
    let fresh_a = runtime.project_state_for_tab("tab-a").unwrap();
    assert!(fresh_a.work_merged_branches.is_empty());
    assert!(fresh_a.active_work_projection_cache.borrow().is_empty());
    assert!(fresh_a.pending_launch_wizard_materializations.is_empty());
    assert!(fresh_a.issue_monitor_scheduled_scans_in_flight.is_empty());
    assert!(!Arc::ptr_eq(&cache_a, &fresh_a.work_items_cache));
    runtime.close_project_tab_events("tab-a");
    let state_b = runtime.project_state_for_tab("tab-b").unwrap();
    assert!(Arc::ptr_eq(&cache_b, &state_b.work_items_cache));
    assert!(state_b.pending_launch_wizard_materializations.contains_key("wizard-tab-b"));
    assert!(state_b.issue_monitor_scheduled_scans_in_flight.contains(&gwt::issue_monitor_prefs_path_for_repo_path(&b)));
    assert!(state_b.active_work_projection_cache.borrow().contains_key("tab-b"));
    assert_eq!(state_b.active_work_projection_payload_cache.borrow().get("tab-b").map(AsRef::as_ref), Some("tab-b"));
}

#[test]
fn project_close_keeps_remote_pane_and_tab_when_daemon_is_unavailable() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let mut runtime = sample_runtime(temp.path(), vec![
        sample_project_tab("tab-a", "A", root, ProjectKind::Git, &[WindowPreset::Shell]),
    ], Some("tab-a"));
    let raw_id = runtime.tabs[0].workspace.persisted().windows[0].id.clone();
    let id = combined_window_id("tab-a", &raw_id);
    runtime.remote_panes.insert(id.clone(), gwt::project_runtime::owner::CloseExactRequest {
        pane_id: id.clone(), incarnation: 7, session_id: None, identity: None,
    });
    let close = runtime.close_window_outcome(&id);
    assert!(!close.closed, "unavailable daemon must not accept a pane close");
    assert!(runtime.window_lookup.contains_key(&id));
    let events = runtime.close_project_tab_events("tab-a");
    assert!(runtime.project_context("tab-a").is_some(), "unacknowledged owner close must not detach project presence");
    assert!(runtime.remote_panes.contains_key(&id));
    assert!(events.iter().any(|event| matches!(&event.event, BackendEvent::CloseProjectError { .. })));
}

#[test]
fn monitor_presentation_ack_cannot_complete_a_replaced_pane() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let mut runtime = sample_runtime(temp.path(), vec![
        sample_project_tab("tab-a", "A", root, ProjectKind::Git, &[WindowPreset::Agent]),
    ], Some("tab-a"));
    let context = runtime.project_context("tab-a").unwrap();
    let raw_id = runtime.tabs[0].workspace.persisted().windows[0].id.clone();
    let id = combined_window_id("tab-a", &raw_id);
    let target = gwt::project_runtime::owner::CloseExactRequest {
        pane_id: id.clone(), incarnation: 7, session_id: Some("session".into()), identity: None,
    };
    runtime.remote_panes.insert(id.clone(), target.clone());
    runtime.issue_monitor_launch_deliveries.insert("delivery".into(),
        super::IssueMonitorLaunchDeliveryState::LaunchedPendingAck { window_id: id.clone() });
    let mut stale = target.clone(); stale.incarnation -= 1;
    let completion = |target, result| super::MonitorPresentationCompleted {
        context: context.clone(), delivery_id: "delivery".into(), target, result,
    };
    runtime.handle_monitor_presentation_completed(completion(stale, Ok(())));
    runtime.handle_monitor_presentation_completed(completion(target.clone(), Err("ACK unavailable".into())));
    assert!(matches!(runtime.issue_monitor_launch_deliveries["delivery"],
        super::IssueMonitorLaunchDeliveryState::LaunchedPendingAck { .. }));
    runtime.handle_monitor_presentation_completed(completion(target, Ok(())));
    assert_eq!(runtime.issue_monitor_launch_deliveries["delivery"],
        super::IssueMonitorLaunchDeliveryState::Launched { window_id: id });
}

#[test]
fn natural_exit_before_launch_receipt_does_not_restore_a_running_pane() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window_at("tab-1", "shell-1", temp.path().into(),
        WindowPreset::Shell, WindowProcessStatus::Starting);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let id = combined_window_id("tab-1", "shell-1");
    runtime.pending_project_launches.insert(id.clone());
    let target = gwt::project_runtime::owner::CloseExactRequest {
        pane_id:id.clone(), incarnation:9, session_id:None,identity:None,
    };
    runtime.handle_remote_pane_completed(super::RemotePaneCompleted {
        context:runtime.project_context("tab-1").unwrap(),receipt:target.clone(),
        status:WindowProcessStatus::Error,remove_window:false,result:Ok(()),
    });
    let completion = daemon_launch_completion(&runtime, &id, Ok(gwt::project_runtime::owner::LaunchReceipt { started_at_ms: None,
        pane_id:id.clone(),incarnation:9,session_id:None,identity:None,
    }));
    runtime.handle_project_launch_completed(completion);
    assert_eq!(runtime.window_status(&id), Some(WindowProcessStatus::Error));
    assert_eq!(runtime.remote_panes.get(&id), Some(&target));
    assert!(!runtime.pending_project_launches.contains(&id));
    assert!(!runtime.pending_remote_pane_completions.contains_key(&id));
}

#[test]
fn committed_monitor_pre_pty_failure_closes_projection_but_manual_failure_stays() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab("tab", "Repo", temp.path().into(), ProjectKind::Git, &[WindowPreset::Agent, WindowPreset::Agent]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab"));
    let ids = runtime.tabs[0].workspace.persisted().windows.iter().map(|window| combined_window_id("tab", &window.id)).collect::<Vec<_>>();
    let mut committed = daemon_launch_completion(&runtime, &ids[0], Err("owner refused preparation".into()));
    committed.monitor_failure_committed = true;
    runtime.handle_project_launch_completed(committed);
    assert!(!runtime.window_lookup.contains_key(&ids[0]), "Monitor diagnostic moves to its durable failure row after commit");
    runtime.handle_project_launch_completed(daemon_launch_completion(&runtime, &ids[1], Err("owner refused preparation".into())));
    assert!(runtime.window_lookup.contains_key(&ids[1]), "manual or uncommitted failure retains its diagnostic pane");
    assert_eq!(runtime.window_status(&ids[1]), Some(WindowProcessStatus::Error));
}
