use super::*;
use crate::app_runtime::{RemoteRuntimeCommandCompletion, RemoteRuntimeCommandKind};

#[test]
fn app_runtime_surface_owner_keeps_pm_settings_separate_and_reuses_them() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::NonRepo, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    for owner in [
        serde_json::Value::Null,
        serde_json::json!("pm"),
        serde_json::json!("pm"),
    ] {
        let request = serde_json::from_value(serde_json::json!({
            "kind": "create_window", "preset": "settings",
            "surface_owner": owner
        }))
        .expect("create request");
        runtime.handle_frontend_event("client-1".to_string(), request);
    }
    runtime.create_window_events(&runtime.test_context(), WindowPreset::Work, None);
    let tab = runtime.tab("tab-1").expect("tab");
    let windows = &tab.workspace.persisted().windows;
    assert_eq!(
        windows.len(),
        3,
        "PM Settings reuse must not steal ordinary Settings or Issues"
    );
    assert_eq!(windows[0].preset, WindowPreset::Settings);
    assert_eq!(windows[1].preset, WindowPreset::Settings);
    assert_eq!(windows[2].preset, WindowPreset::Issue);
    let snapshot = serde_json::to_value(runtime.workspace_view_for_tab(tab)).expect("snapshot");
    assert_eq!(snapshot["windows"][1]["surface_owner"], "pm");
    assert!(windows.iter().all(|window| !window.is_pm));
}

#[test]
fn app_runtime_surface_owner_cannot_promote_an_agent_to_pm() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::NonRepo, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let request = serde_json::from_value(serde_json::json!({
        "kind": "create_window", "preset": "codex", "surface_owner": "pm"
    }))
    .expect("agent request");
    runtime.handle_frontend_event("client-1".to_string(), request);
    for id in runtime.runtimes.keys().cloned().collect::<Vec<_>>() {
        runtime.stop_window_runtime(&id);
    }
    let tab = runtime.tab("tab-1").expect("tab");
    let snapshot = serde_json::to_value(runtime.workspace_view_for_tab(tab)).expect("snapshot");
    assert_eq!(snapshot["windows"][0]["is_pm"], false);
    assert!(snapshot["windows"][0].get("surface_owner").is_none());
}

#[test]
fn app_runtime_surface_owner_start_work_shell_is_agents_and_temporary() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::NonRepo, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let config = gwt::ShellLaunchConfig {
        working_dir: Some(temp.path().join("missing-worktree")),
        branch: None,
        base_branch: None,
        display_name: "Shell".to_string(),
        runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
        docker_service: None,
        docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
        windows_shell: None,
        env_vars: HashMap::new(),
        remove_env: Vec::new(),
        command_override: Some("missing-surface-owner-fixture".to_string()),
        command_args_override: None,
    };
    runtime
        .spawn_wizard_shell_window("tab-1", config)
        .expect("Shell window");
    // The fixture Shell preparation must finish.
    while !recorded_events.lock().expect("events").iter().any(|event| {
        matches!(
            recorded_project_payload(event),
            UserEvent::RemoteOwnerLaunchComplete(_)
        )
    }) {
        thread::sleep(Duration::from_millis(100));
    }
    let tab = runtime.tab("tab-1").expect("tab");
    let window = &tab.workspace.persisted().windows[0];
    assert_eq!(window.preset, WindowPreset::Shell);
    assert!(!window.persist);
    assert!(window.session_id.is_none());
    let snapshot = serde_json::to_value(runtime.workspace_view_for_tab(tab)).expect("snapshot");
    assert_eq!(snapshot["windows"][0]["surface_owner"], "agents");
    assert!(tab.workspace.persistable_state().windows.is_empty());
}

#[test]
fn agent_bootstrap_spawn_routes_apply_resource_policy_before_release() {
    let source = include_str!("../../project_runtime.rs");
    let direct = source
        .split("pub fn spawn_unbound_pane(")
        .nth(1)
        .and_then(|tail| tail.split("pub fn spawn_bound_pane(").next())
        .expect("direct spawn route body");
    assert!(
        direct.contains("policy_gate"),
        "direct AgentBootstrap route must consult the launch resource policy"
    );
    assert!(
        direct.contains("new_pending_with_spawn_config"),
        "policy-bearing direct launches must use the PTY start gate"
    );
    assert!(
        direct.contains("new_with_spawn_config"),
        "Shell launches must keep the direct PTY route"
    );
    let apply = direct.find("apply_policy(").expect("direct apply_policy");
    let release = direct.find(".release()").expect("direct release");
    assert!(apply < release, "policy must be applied before release");

    let bound = source
        .split("pub fn spawn_bound_pane(")
        .nth(1)
        .and_then(|tail| tail.split("#[cfg(test)]").next())
        .expect("bound spawn route body");
    let apply = bound.find("apply_policy(").expect("bound apply_policy");
    let release = bound.find(".release()").expect("bound release");
    assert!(
        apply < release,
        "bound policy must be applied before release"
    );
}

/// Issue #3942: `setpriority` returns EPERM on hosts where the launcher may
/// not renice the target's process group. Priority tuning is an optimization,
/// so neither spawn route may turn it into `PTY creation failed`.
#[test]
fn agent_resource_policy_failure_never_fails_the_spawn_routes() {
    let source = include_str!("../../project_runtime.rs");
    let direct = source
        .split("pub fn spawn_unbound_pane(")
        .nth(1)
        .and_then(|tail| tail.split("pub fn spawn_bound_pane(").next())
        .expect("direct spawn route body");
    let bound = source
        .split("pub fn spawn_bound_pane(")
        .nth(1)
        .and_then(|tail| tail.split("#[cfg(test)]").next())
        .expect("bound spawn route body");

    for (route, body) in [("direct", direct), ("bound", bound)] {
        let apply = body
            .find("best_effort_apply_policy(")
            .expect("best-effort policy application");
        let statement_end = body[apply..].find(';').expect("apply_policy statement end");
        let statement = &body[apply..apply + statement_end];
        for propagation in ["?", ".unwrap(", ".expect(", "map_err"] {
            assert!(
                !statement.contains(propagation),
                "{route} route must not turn a resource policy failure into a launch failure: \
                 {statement}"
            );
        }
    }

    // The routes cannot re-introduce the failure path even by editing the
    // statement: the helper owns the call and hands no outcome back.
    let helper = source
        .split("fn best_effort_apply_policy(")
        .nth(1)
        .expect("best-effort helper");
    let signature = &helper[..helper.find('{').expect("helper body")];
    assert!(
        !signature.contains("->"),
        "the best-effort helper must not return an outcome the routes could propagate: {signature}"
    );
}

/// Issue #3942 AC-2 / AC-3: a rejected policy is a single warning, never an
/// error that the launch routes can turn into a user-facing "Agent error".
#[test]
fn agent_resource_policy_failure_warns_once_and_keeps_the_launch() {
    let events = capture_tracing_events(|| {
        gwt::project_runtime::note_unapplied_agent_resource_policy_for_test(
            "window-3942",
            Err(gwt_terminal::TerminalError::PtyCreationFailed {
                reason: "apply process policy: setpriority(pgrp 4242, nice 10): \
                     Operation not permitted (os error 1)"
                    .to_string(),
            }),
        );
    });
    let policy_events: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(event.fields.get("message"), Some(message) if message.contains("resource policy"))
        })
        .collect();
    assert_eq!(
        policy_events.len(),
        1,
        "a rejected resource policy must be recorded exactly once: {events:?}"
    );
    let warning = policy_events[0];
    assert_eq!(
        warning.level,
        Level::WARN,
        "a rejected resource policy must stay at warn level: {warning:?}"
    );
    assert_eq!(
        warning.fields.get("window_id").map(String::as_str),
        Some("window-3942"),
        "the warning must name the window: {warning:?}"
    );
    assert!(
        matches!(warning.fields.get("error"), Some(error) if error.contains("setpriority")),
        "the warning must keep the platform reason: {warning:?}"
    );

    let applied = capture_tracing_events(|| {
        gwt::project_runtime::note_unapplied_agent_resource_policy_for_test("window-3942", Ok(()));
    });
    assert!(
        applied.iter().all(|event| !matches!(
            event.fields.get("message"),
            Some(message) if message.contains("resource policy")
        )),
        "an applied resource policy must stay silent: {applied:?}"
    );
}

#[test]
fn gwt_input_trace_markers_exclude_payload_lengths_and_raw_errors() {
    for (source_name, source) in [
        (
            "embedded_server.rs",
            include_str!("../../embedded_server.rs"),
        ),
        ("app_runtime/pty_io.rs", include_str!("../pty_io.rs")),
        (
            "project_runtime/agent_dispatch.rs",
            include_str!("../../project_runtime/agent_dispatch.rs"),
        ),
        ("pane_runtime.rs", include_str!("../../pane_runtime.rs")),
    ] {
        for (index, tail) in source
            .split("target: \"gwt_input_trace\"")
            .skip(1)
            .enumerate()
        {
            let marker = tail.split_once(");").map_or(tail, |(marker, _)| marker);
            for forbidden in ["data_len,", "text_len,", "chunk_len", "error =", "%error,"] {
                assert!(
                    !marker.contains(forbidden),
                    "{source_name} gwt_input_trace marker #{index} contains forbidden field {forbidden}: {marker}",
                );
            }
        }
    }
}

#[test]
fn backend_gwt_input_trace_markers_use_stage_local_exact_allowlists() {
    let expected = HashMap::from([
        // Physical GUI input and its fast path were removed. Future markers
        // in either adapter still require an explicit privacy allowlist.
        ("app_runtime/pty_io.rs", HashMap::new()),
        ("project_runtime/agent_dispatch.rs", HashMap::new()),
        (
            "pane_runtime.rs",
            HashMap::from([(
                "reader_pane_lock",
                vec!["lock_wait_us", "parse_us", "stage", "window_id"],
            )]),
        ),
        (
            "embedded_server.rs",
            HashMap::from([(
                "ws_dispatch",
                vec!["client_id", "seq", "stage", "window_id"],
            )]),
        ),
    ]);
    for (source_name, source) in [
        (
            "embedded_server.rs",
            include_str!("../../embedded_server.rs"),
        ),
        ("app_runtime/pty_io.rs", include_str!("../pty_io.rs")),
        (
            "project_runtime/agent_dispatch.rs",
            include_str!("../../project_runtime/agent_dispatch.rs"),
        ),
        ("pane_runtime.rs", include_str!("../../pane_runtime.rs")),
    ] {
        let mut actual = HashMap::new();
        for tail in source.split("target: \"gwt_input_trace\"").skip(1) {
            let marker = tail.split_once(");").map_or(tail, |(marker, _)| marker);
            let stage = marker
                .lines()
                .find_map(|line| {
                    line.trim()
                        .strip_prefix("stage = \"")
                        .and_then(|line| line.strip_suffix("\","))
                })
                .expect("gwt_input_trace marker must declare one literal stage");
            let mut fields = marker
                .lines()
                .filter_map(|line| {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('"') {
                        return None;
                    }
                    let field = line
                        .split_once(" =")
                        .map_or_else(|| line.strip_suffix(','), |(field, _)| Some(field))?;
                    (!field.is_empty()
                        && field
                            .chars()
                            .all(|character| character == '_' || character.is_ascii_alphanumeric()))
                    .then_some(field)
                })
                .collect::<Vec<_>>();
            fields.sort_unstable();
            // A stage can have separate WARN/DEBUG sites; audit every site
            // before collecting stages so one cannot hide another's fields.
            assert_eq!(
                Some(&fields),
                expected[source_name].get(stage),
                "{source_name} gwt_input_trace stage {stage} changed its allowed fields",
            );
            actual.insert(stage, fields);
        }
        assert_eq!(
            actual,
            expected[source_name],
            "{source_name} gwt_input_trace fields changed without an explicit stage-local allowlist update",
        );
    }
}

#[test]
fn resumed_agent_window_accepts_terminal_input_and_attachment_staging() {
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
        .create_from_base(&base, "work/resumed-input", &worktree)
        .unwrap();
    let custom = pane_control_tests::control_custom_agent();
    persist_owner_fixture_agent(custom.command, custom.default_args);
    let mut source = gwt_agent::Session::new(
        &worktree,
        "work/resumed-input",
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
        WindowProcessStatus::Stopped,
    );
    tab.workspace
        .set_session_id("agent-1", Some(source.id.clone()));
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let window_id = combined_window_id("tab-1", "agent-1");
    let (executor, owner, _events, error, pane_id) = drive_owner_restore_fixture(
        &mut runtime,
        &window_id,
        source,
        gwt_agent::SessionLaunchOrigin::UserRestart,
    );
    assert!(
        error.is_none(),
        "actual configured Custom restore: {error:?}"
    );
    let incarnation = runtime.runtimes[&window_id].incarnation;
    let probe = executor
        .block_on(owner.probe(&pane_id, incarnation))
        .unwrap();
    assert_eq!(
        probe.session.as_ref().unwrap().session_mode,
        gwt_agent::SessionMode::Resume
    );
    assert!(
        probe.writer.is_some(),
        "the restored physical owner registers its current writer"
    );
    let context = runtime.test_context();
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = owner.client().identity().cloned();
    let before = probe.pty.ordinary_input_revision().unwrap();
    let terminal_events = runtime.terminal_input_events(&window_id, "mutating prompt\r");
    assert!(
        terminal_events.is_empty(),
        "restored input enters the exact owner adapter: {terminal_events:?}"
    );
    assert!(drain_browser_owner_input(&mut runtime).is_empty());
    assert!(probe.pty.ordinary_input_revision().unwrap() > before);
    let queued = runtime.pane_send_input_to_window_events(
        "client-1".into(),
        &window_id,
        "pane input\r",
        None,
    );
    assert!(queued.is_empty(), "pane input waits for its real owner ACK");
    let pane_send_events = drain_browser_owner_input(&mut runtime);
    assert!(
        pane_send_events
            .iter()
            .any(|event| matches!(&event.event, BackendEvent::PaneSendResult { ok: true, .. })),
        "pane.write into the actual resumed agent must succeed: {pane_send_events:?}"
    );
    let uploaded_path = temp.path().join("resumed-image-upload");
    fs::write(&uploaded_path, [1_u8]).unwrap();
    runtime
        .attachment_uploads
        .insert(
            "resumed-image-upload".into(),
            UploadedAttachment {
                path: uploaded_path,
                filename: "pasted.png".into(),
                mime_type: Some("image/png".into()),
                size: 1,
            },
        )
        .unwrap();
    let event = super::work_projection_tests::qualified_attachment_event(
        &runtime,
        &window_id,
        serde_json::json!({
            "kind":"paste_image_uploaded", "id":window_id, "operation_id":"resumed-attachment",
            "upload_id":"resumed-image-upload", "mime_type":"image/png", "filename":"pasted.png", "size":1
        }),
    );
    let attachment_before = probe.pty.ordinary_input_revision().unwrap();
    let attachment_events = runtime.handle_frontend_event("client-1".into(), event);
    assert!(
        attachment_events.iter().any(|event| matches!(
            event.event,
            BackendEvent::AttachmentProgress {
                phase: AttachmentProgressPhase::Queued,
                ..
            }
        )),
        "restored attachment staging must not be denied: {attachment_events:?}"
    );
    let completed = super::work_projection_tests::drain_attachment_work(&mut runtime);
    assert!(
        completed.iter().any(|event| matches!(
            event.event,
            BackendEvent::AttachmentProgress {
                phase: AttachmentProgressPhase::Attached,
                ..
            }
        )),
        "the resumed owner must acknowledge its physical attachment write: {completed:?}"
    );
    assert_eq!(
        probe.pty.ordinary_input_revision().unwrap(),
        attachment_before + 1
    );
    assert!(
        probe.pty.has_unsent_user_input(),
        "attachment never appends CR"
    );
    assert!(
        worktree.join(".gwt/drop-files").exists(),
        "attachment bytes are staged in the actual resumed worktree"
    );
    executor
        .block_on(
            owner.command(gwt::project_runtime::events::OwnerCommand::Close {
                id: pane_id,
                incarnation,
            }),
        )
        .unwrap();
    assert!(probe.pty.tree_exit_confirmed());
    executor.block_on(owner.shutdown());
}

#[test]
fn browser_terminal_input_waits_for_each_exact_owner_ack_before_dispatching_next_chunk() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let before = probe.pty.ordinary_input_revision().unwrap();
    for chunk in ["ASCII", "日本語", "paste\r"] {
        assert!(runtime.terminal_input_events(&id, chunk).is_empty());
    }
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued input fixture");
    };
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "independent HTTP workers can overtake earlier terminal chunks"
    );
    // A healthy inventory refresh must retain the exact lane and its busy hint.
    let context = runtime.test_context();
    let client = runtime.runtimes[&id].client.clone();
    let snapshot = owner_fixture_block_on(client.command(
        gwt::project_runtime::events::OwnerCommand::Snapshot {
            id: probe.id.clone(),
            incarnation: probe.incarnation,
        },
    ))
    .unwrap();
    runtime.install_remote_owner_projection(
        &context,
        &id,
        client,
        serde_json::from_value(snapshot).unwrap(),
        probe.session.clone(),
    );
    assert!(runtime.runtimes[&id]
        .has_unsent_user_input
        .load(Ordering::Acquire));
    assert!(drain_browser_owner_input(&mut runtime).is_empty());
    assert_eq!(probe.pty.ordinary_input_revision(), Some(before + 3));
}

#[test]
fn browser_terminal_input_ignores_unrelated_acks_and_discards_a_failed_tail() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    for client in ["first", "second", "third"] {
        assert!(runtime
            .pane_send_input_to_window_events(client.into(), &id, client, None)
            .is_empty());
    }
    let context = runtime.test_context();
    let (connection_id, token) = runtime.runtimes[&id].input_in_flight.unwrap();
    let identity = runtime.runtimes[&id].owner_identity.clone();
    let incarnation = runtime.runtimes[&id].incarnation;
    let completion =
        |input_command_id: Option<uuid::Uuid>, result| RemoteRuntimeCommandCompletion {
            context: context.clone(),
            connection_id,
            identity: identity.clone(),
            id: id.clone(),
            incarnation,
            kind: RemoteRuntimeCommandKind::Input {
                reply_client: input_command_id.map(|_| "first".into()),
                request_id: None,
            },
            approval_resolution_started: false,
            input_command_id,
            attachment_outcome: None,
            result,
        };
    for unrelated in [None, Some(uuid::Uuid::new_v4())] {
        runtime.handle_remote_runtime_command_complete(completion(unrelated, Ok(None)));
        assert_eq!(
            runtime.runtimes[&id].input_in_flight,
            Some((connection_id, token))
        );
        assert_eq!(runtime.runtimes[&id].pending_input_commands.len(), 2);
    }
    let events = runtime.handle_remote_runtime_command_complete(completion(
        Some(token),
        Err("uncertain input".into()),
    ));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(&event.event, BackendEvent::PaneSendResult { ok: false, .. }))
            .count(),
        3
    );
    assert!(runtime.runtimes[&id].input_in_flight.is_none());
    assert!(runtime.runtimes[&id].pending_input_commands.is_empty());
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "failed input must never dispatch its tail"
    );
}

/// A text that gwt sent met a question on the screen. The person's key that
/// waited behind it answers that question, and is written.
#[test]
fn a_text_refused_at_a_question_leaves_the_keys_of_the_person() {
    for (reason, kept) in [
        (gwt::project_runtime::events::QUESTION_ON_SCREEN, true),
        ("uncertain input", false),
    ] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
        runtime.pane_send_input_to_window_events("first".into(), &id, "from Home", None);
        runtime.terminal_input_events(&id, "\r");
        runtime.pane_send_input_to_window_events("second".into(), &id, "from Home too", None);
        let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
            panic!("queued fixture")
        };
        // The question stands on the screen before the owner takes the text.
        tasks.lock().unwrap().clear();
        let before = probe.pty.ordinary_input_revision().unwrap();
        let (connection_id, token) = runtime.runtimes[&id].input_in_flight.unwrap();
        let events =
            runtime.handle_remote_runtime_command_complete(RemoteRuntimeCommandCompletion {
                context: runtime.test_context(),
                connection_id,
                identity: runtime.runtimes[&id].owner_identity.clone(),
                id: id.clone(),
                incarnation: runtime.runtimes[&id].incarnation,
                kind: RemoteRuntimeCommandKind::Input {
                    reply_client: Some("first".into()),
                    request_id: None,
                },
                approval_resolution_started: false,
                input_command_id: Some(token),
                attachment_outcome: None,
                result: Err(reason.into()),
            });
        let refused = |events: &[OutboundEvent]| {
            events
                .iter()
                .filter(|event| {
                    matches!(&event.event, BackendEvent::PaneSendResult { ok: false, .. })
                })
                .count()
        };
        assert_eq!(refused(&events), 2, "{reason}: both texts are told");
        let lost = events
            .iter()
            .any(|event| matches!(&event.event, BackendEvent::WindowCommandError { .. }));
        assert_eq!(lost, !kept, "{reason}");
        drain_browser_owner_input(&mut runtime);
        assert_eq!(
            probe.pty.ordinary_input_revision(),
            Some(before + u64::from(kept)),
            "{reason}"
        );
        assert!(runtime.runtimes[&id].input_in_flight.is_none());
        assert!(runtime.runtimes[&id].pending_input_commands.is_empty());
    }
}

/// agent-interruption-lifecycle FR-093: a message that got no Enter did not go,
/// so the person can send it again. Of any other nobody can say that.
#[test]
fn a_message_that_got_no_enter_can_be_sent_again() {
    use gwt::pm_words::Begun;
    use gwt_terminal::submit::{ENTER_IS_NOT_FOR_THE_TEXT, WORDS_WAIT};
    for (reason, sent_again) in [
        (WORDS_WAIT, Begun::New),
        (ENTER_IS_NOT_FOR_THE_TEXT, Begun::New),
        ("write failed", Begun::Unsure),
    ] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
        let context = runtime.test_context();
        let words = Arc::clone(&runtime.project_state_mut(&context).unwrap().pm_words);
        let send = || {
            let now = gwt_core::timestamp::UtcTimestamp::now();
            let sender = ("phone".to_string(), 7);
            let mut words = words.lock().unwrap();
            words.begin(Some("m1"), sender, Some("s1"), "Go on", now)
        };
        assert_eq!(send(), Begun::New);
        runtime.pane_send_input_to_window_events("phone".into(), &id, "Go on\r", Some(7));
        let (connection_id, token) = runtime.runtimes[&id].input_in_flight.unwrap();
        let completion = RemoteRuntimeCommandCompletion {
            context,
            connection_id,
            identity: runtime.runtimes[&id].owner_identity.clone(),
            id: id.clone(),
            incarnation: runtime.runtimes[&id].incarnation,
            kind: RemoteRuntimeCommandKind::Input {
                reply_client: Some("phone".into()),
                request_id: Some(7),
            },
            approval_resolution_started: false,
            input_command_id: Some(token),
            attachment_outcome: None,
            result: Err(format!("PTY I/O error: {reason}")),
        };
        runtime.handle_remote_runtime_command_complete(completion);
        assert_eq!(send(), sent_again, "{reason}");
    }
}

/// gwt types a notice for the PM, and holds the pane for about a second. What
/// the person sends then comes right after it.
#[test]
fn words_sent_while_gwt_types_wait_for_it() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let notice = probe.pty.reserve_input_transaction().unwrap();
    let typing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(notice);
    });
    runtime.pane_send_input_to_window_events("home".into(), &id, "How is it going?\r", None);
    let events = drain_browser_owner_input(&mut runtime);
    typing.join().unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(&event.event, BackendEvent::PaneSendResult { ok: true, .. })),
        "{events:?}"
    );
}

/// Words that wait do not go into a question that opens meanwhile, and neither
/// does a key that was pressed before anyone saw it.
#[test]
fn words_that_wait_do_not_answer_a_question() {
    const QUESTION: &str = "\x1b[2J\x1b[HDo you want to proceed?\r\n\u{276f} 1. Yes\r\n  2. Yes, and don't ask again\r\n  3. No\r\n\r\nEnter to confirm \u{b7} Esc to cancel";
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let notice = probe.pty.reserve_input_transaction().unwrap();
    let pane = probe.pane.clone();
    let typing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        pane.lock().unwrap().process_bytes(QUESTION.as_bytes());
        std::thread::sleep(Duration::from_millis(200));
        drop(notice);
    });
    let before = probe.pty.ordinary_input_revision();
    runtime.pane_send_input_to_window_events("home".into(), &id, "How is it going?\r", None);
    runtime.terminal_input_events(&id, "\r");
    let events = drain_browser_owner_input(&mut runtime);
    typing.join().unwrap();
    assert!(
        events.iter().any(|event| matches!(&event.event,
            BackendEvent::PaneSendResult { ok: false, error: Some(error), .. }
                if error.contains("began to ask a question"))),
        "{events:?}"
    );
    assert_eq!(
        probe.pty.ordinary_input_revision(),
        before,
        "nothing written"
    );
}

#[test]
fn browser_terminal_input_discards_the_tail_when_next_worker_cannot_start() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    for client in ["first", "second", "third"] {
        runtime.pane_send_input_to_window_events(client.into(), &id, client, None);
    }
    let (connection_id, token) = runtime.runtimes[&id].input_in_flight.unwrap();
    let completion = RemoteRuntimeCommandCompletion {
        context: runtime.test_context(),
        connection_id,
        identity: runtime.runtimes[&id].owner_identity.clone(),
        id: id.clone(),
        incarnation: runtime.runtimes[&id].incarnation,
        kind: RemoteRuntimeCommandKind::Input {
            reply_client: Some("first".into()),
            request_id: None,
        },
        approval_resolution_started: false,
        input_command_id: Some(token),
        attachment_outcome: None,
        result: Ok(Some(gwt::project_runtime::events::OwnerInputObservation {
            revision: 1,
            has_unsent_user_input: false,
            human_input_elapsed_ms: None,
        })),
    };
    runtime.blocking_tasks = BlockingTaskSpawner::failing("fixture worker admission");
    let events = runtime.handle_remote_runtime_command_complete(completion);
    let outcomes = events
        .iter()
        .filter_map(|event| match &event.event {
            BackendEvent::PaneSendResult { ok, .. } => Some(*ok),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(outcomes, vec![true, false, false]);
    assert!(runtime.runtimes[&id].input_in_flight.is_none());
    assert!(runtime.runtimes[&id].pending_input_commands.is_empty());
    assert!(
        !runtime.pane_has_unsent_user_input(&id),
        "discarded, unwritten input must not retain the lane's busy hint"
    );
}

#[test]
fn browser_terminal_input_discards_unwritten_tail_on_owner_connection_loss() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    for client in ["first", "second", "third"] {
        runtime.pane_send_input_to_window_events(client.into(), &id, client, None);
    }
    let (connection_id, token) = runtime.runtimes[&id].input_in_flight.unwrap();
    let old_completion = RemoteRuntimeCommandCompletion {
        context: runtime.test_context(),
        connection_id,
        identity: runtime.runtimes[&id].owner_identity.clone(),
        id: id.clone(),
        incarnation: runtime.runtimes[&id].incarnation,
        kind: RemoteRuntimeCommandKind::Input {
            reply_client: Some("first".into()),
            request_id: None,
        },
        approval_resolution_started: false,
        attachment_outcome: None,
        input_command_id: Some(token),
        result: Ok(None),
    };
    let context = runtime.test_context();
    let events = runtime.handle_project_owner_health(
        &context,
        2,
        None,
        gwt::protocol::ProjectOwnerHealthView {
            record_repair: None,
            recovery_id: None,
            project_key: context.project_key.to_string(),
            state: gwt::protocol::ProjectOwnerHealthState::Degraded,
            detail: Some("fixture connection loss".into()),
        },
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(&event.event, BackendEvent::PaneSendResult { ok: false, .. }))
            .count(),
        3
    );
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::PaneSendResult { error: Some(error), .. } if error.contains("uncertain"))));
    let outcome = runtime.handle_remote_runtime_command_complete(old_completion);
    assert!(outcome.is_empty(), "discarded send must settle only once");
    assert!(runtime.runtimes[&id].input_in_flight.is_none());
    assert!(runtime.runtimes[&id].pending_input_commands.is_empty());
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "connection loss must not forward or replay the tail"
    );
}

#[test]
fn browser_terminal_final_ack_reconciles_a_newer_input_observation() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    runtime.terminal_input_events(&id, "queued\r");
    let (connection_id, token) = runtime.runtimes[&id].input_in_flight.unwrap();
    let completion = |input_command_id, revision| RemoteRuntimeCommandCompletion {
        context: runtime.test_context(),
        connection_id,
        identity: runtime.runtimes[&id].owner_identity.clone(),
        id: id.clone(),
        incarnation: runtime.runtimes[&id].incarnation,
        kind: RemoteRuntimeCommandKind::Input {
            reply_client: None,
            request_id: None,
        },
        approval_resolution_started: false,
        attachment_outcome: None,
        input_command_id,
        result: Ok(Some(gwt::project_runtime::events::OwnerInputObservation {
            revision,
            has_unsent_user_input: false,
            human_input_elapsed_ms: None,
        })),
    };
    let newer_mobile = completion(None, 2);
    let older_desktop = completion(Some(token), 1);
    runtime.handle_remote_runtime_command_complete(newer_mobile);
    assert!(runtime.pane_has_unsent_user_input(&id));
    runtime.handle_remote_runtime_command_complete(older_desktop);
    assert_eq!(runtime.runtimes[&id].input_observation.unwrap().revision, 2);
    assert!(!runtime.pane_has_unsent_user_input(&id));
}

#[test]
fn browser_pane_close_reports_pending_send_outcomes_once() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    for client in ["first", "second"] {
        runtime.pane_send_input_to_window_events(client.into(), &id, client, None);
    }
    runtime.queue_window_close_finalizer(&id, None, None, false, None, None, Default::default());
    let AppEventProxy::Stub(events) = &runtime.proxy else {
        panic!("event sink");
    };
    let immediate_failures = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            UserEvent::Dispatch(events) => Some(
                events
                    .iter()
                    .filter(|event| {
                        matches!(&event.event, BackendEvent::PaneSendResult { ok: false, .. })
                    })
                    .count(),
            ),
            _ => None,
        })
        .sum::<usize>();
    assert_eq!(immediate_failures, 2);
    assert!(drain_browser_owner_input(&mut runtime).is_empty());
    assert!(drain_browser_owner_input(&mut runtime).is_empty());
}

#[test]
fn browser_pane_send_correlates_success_refusal_and_uncertain_input() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let session = probe.session.as_ref().unwrap().id.clone();
    let request = |session_id: &str, request_id: u64| {
        serde_json::from_value(serde_json::json!({
            "kind": "pane_send_input", "session_id": session_id,
            "text": "hello", "request_id": request_id
        }))
        .unwrap()
    };
    assert!(runtime
        .handle_frontend_event("origin".into(), request(&session, 17))
        .is_empty());
    let events = drain_browser_owner_input(&mut runtime);
    assert_eq!(
        serde_json::to_value(&events[0].event).unwrap()["request_id"],
        17
    );
    let refused = runtime.handle_frontend_event("origin".into(), request("missing", 18));
    let wire = serde_json::to_value(&refused[0].event).unwrap();
    assert_eq!(wire["ok"], false);
    assert_eq!(wire["request_id"], 18);
    assert!(wire["window_id"].is_null());
    assert!(runtime
        .handle_frontend_event("origin".into(), request(&session, 19))
        .is_empty());
    assert!(runtime
        .handle_frontend_event("origin".into(), request(&session, 20))
        .is_empty());
    let discarded = runtime.discard_pending_remote_input(&id, "owner disconnected");
    let wire = serde_json::to_value(&discarded[0].event).unwrap();
    assert_eq!(wire["ok"], false);
    assert_eq!(wire["request_id"], 19);
    assert!(wire["error"].as_str().unwrap().contains("uncertain"));
    assert_eq!(discarded.len(), 2);
    assert_eq!(
        serde_json::to_value(&discarded[1].event).unwrap()["request_id"],
        20
    );
}

/// Its terminal stays open at "Please run /login", so putting the task back
/// starts no new one: without a word nothing went on after the sign-in.
#[test]
fn a_task_put_back_after_a_sign_in_tells_its_open_agent_to_go_on() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    assert!(runtime.tabs[0]
        .workspace
        .set_linked_issue_number("agent", Some(42)));
    // The fixture's agent is the Project Manager; here it works on a task.
    let state = runtime.project_state_mut(&context).unwrap();
    state.pm_sessions.clear();
    state.saved_pm_session = None;
    let told = |runtime: &mut AppRuntime, issues: [u64; 2]| {
        let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
            panic!("queued fixture workers");
        };
        let tasks = Arc::clone(tasks);
        let before = tasks.lock().unwrap().len();
        assert!(runtime
            .go_on_after_sign_in_events(&context, &issues.into())
            .is_empty());
        let after = tasks.lock().unwrap().len();
        after - before
    };
    runtime.window_details.insert(
        id.clone(),
        "claude usage limit reached — reset time unknown".into(),
    );
    assert_eq!(told(&mut runtime, [42, 43]), 0, "a limit ends by itself");
    runtime.window_details.insert(
        id,
        gwt::scheduler::provider_reauthentication_required_message("claude"),
    );
    assert_eq!(told(&mut runtime, [7, 8]), 0, "other tasks");
    assert_eq!(told(&mut runtime, [42, 43]), 1);
    let failures = drain_browser_owner_input(&mut runtime);
    assert!(failures.is_empty(), "the agent took it: {failures:?}");
    // The Project Manager was signed out as well, and no round reaches it.
    let session = probe.session.as_ref().unwrap().id.clone();
    let root = context.project_root.clone();
    let state = runtime.project_state_mut(&context).unwrap();
    state.pm_sessions.insert(root, session);
    assert_eq!(told(&mut runtime, [7, 8]), 1, "once for all of them");
}

/// FR-180: whoever ends the wait, the open agent hears it once.
#[test]
fn an_open_agent_goes_on_once_its_task_no_longer_waits_for_the_sign_in() {
    use gwt::MonitorInboxState::{Launched, NeedsHuman, Queued};
    let reason = gwt::scheduler::provider_reauthentication_required_message("claude");
    let parked = || (NeedsHuman, reason.clone());
    let free = |state| (state, String::new());
    // What each list says of the task, and how often its agent is told.
    let lists = [
        vec![
            (free(Launched), 0),
            (parked(), 0),
            (parked(), 0),
            (free(Queued), 1),
            (free(Launched), 0),
        ],
        // Put back before a restarted gwt saw it wait.
        vec![(free(Queued), 1), (free(Launched), 0)],
        // A person stopped it meanwhile, and put it back later.
        vec![
            (free(Launched), 0),
            (parked(), 0),
            ((NeedsHuman, "stopped".into()), 0),
            (free(Queued), 0),
        ],
    ];
    for (case, list) in lists.into_iter().enumerate() {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
        let context = runtime.test_context();
        assert!(runtime.tabs[0]
            .workspace
            .set_linked_issue_number("agent", Some(42)));
        let state = runtime.project_state_mut(&context).unwrap();
        state.pm_sessions.clear();
        state.saved_pm_session = None;
        if case == 1 {
            runtime.window_details.insert(id.clone(), reason.clone());
        }
        for (step, ((state, message), times)) in list.into_iter().enumerate() {
            let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
                panic!("queued fixture workers");
            };
            let tasks = Arc::clone(tasks);
            let before = tasks.lock().unwrap().len();
            let mut item = super::pm_wake_inbox_item(42, state);
            if !message.is_empty() {
                runtime.window_details.insert(id.clone(), message.clone());
                item.error_message = Some(message);
            }
            runtime.sign_in_waits_over_events(&context.project_root, &[item]);
            let told = tasks.lock().unwrap().len() - before;
            assert_eq!(told, times, "case {case}, step {step}");
        }
    }
}

#[test]
fn browser_pane_send_input_requires_the_session_owning_project() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, _window_id) = owner_browser_input_fixture(temp.path());
    let session_id = &probe.session.as_ref().unwrap().id;
    let b = runtime.test_context().project_key;
    let a = gwt_core::paths::resolve_project_scope(&temp.path().join("foreign")).hash;
    let refused = runtime.pane_send_input_for_project_events(
        "client-a".into(),
        &a,
        session_id,
        "foreign",
        Some(71),
    );
    assert!(matches!(
        &refused[0].event,
        BackendEvent::PaneSendResult {
            ok: false,
            request_id: Some(71),
            ..
        }
    ));
    let accepted = runtime.pane_send_input_for_project_events(
        "client-b".into(),
        &b,
        session_id,
        "own",
        Some(72),
    );
    assert!(
        accepted.is_empty(),
        "own input is queued to the actual owner"
    );
    let accepted = drain_browser_owner_input(&mut runtime);
    assert!(matches!(
        &accepted[0].event,
        BackendEvent::PaneSendResult {
            ok: true,
            request_id: Some(72),
            ..
        }
    ));
}

#[test]
fn pty_writer_registration_preserves_inactive_project_ownership() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tabs = ["a", "b"]
        .into_iter()
        .map(|id| {
            fs::create_dir_all(temp.path().join(id)).unwrap();
            sample_project_tab_with_window_at(
                id,
                "agent",
                temp.path().join(id),
                WindowPreset::Agent,
                WindowProcessStatus::Running,
            )
        })
        .collect();
    let mut runtime = sample_runtime(temp.path(), tabs, Some("b"));
    let window_id = "a::agent";
    insert_test_pane_runtime(&mut runtime, window_id);
    let probe = owner_runtime_probe(&runtime, window_id);
    let writer = probe.writer.as_ref().expect("actual owner writer");
    assert_eq!(
        writer.project_key,
        runtime.project_tab_incarnations["a"].project_key
    );
    assert_ne!(
        writer.project_key,
        runtime.project_tab_incarnations["b"].project_key
    );
    assert!(Arc::ptr_eq(&writer.handle, &probe.pty));
}

#[test]
fn pty_writer_registration_rejects_a_window_without_project_ownership() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let project = temp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let owner = owner_fixture_block_on(
        gwt::project_runtime::test_support::ProjectOwnerHarness::start(&project),
    )
    .unwrap();
    let window_id = "unknown::agent";
    let (command, args) = long_running_test_command();
    let launched = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::LaunchShell {
            id: window_id.into(),
            command,
            args,
            cols: 80,
            rows: 24,
        },
    ));
    assert!(
        launched.is_err(),
        "a foreign pane must be refused before writer installation"
    );
    assert!(owner_fixture_block_on(owner.probe(window_id, 1)).is_err());
}

#[test]
fn deregistering_pty_writer_invalidates_the_removed_generation() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        temp.path().join("repo"),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1";
    insert_test_pane_runtime(&mut runtime, window_id);
    let old_generation = owner_runtime_probe(&runtime, window_id)
        .writer
        .expect("actual owner writer")
        .handle
        .clone();
    close_test_owner_runtime(&mut runtime, window_id);
    assert!(
        old_generation.write_input(b"late submit").is_err(),
        "a detached PM worker must not write into a deregistered PTY generation"
    );
}

#[test]
fn deregistering_pty_writer_can_finish_while_a_reserved_submit_is_settling() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        temp.path().join("repo"),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-1";
    insert_test_pane_runtime(&mut runtime, window_id);
    let probe = owner_runtime_probe(&runtime, window_id);
    let old_generation = probe.writer.expect("actual owner writer").handle.clone();
    let reservation = Arc::clone(&old_generation)
        .reserve_input_transaction()
        .expect("reserve protected submit");
    let owner = project_owner_fixture(&mut runtime, window_id);
    let closed_while_reserved = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bound the actual owner Close IPC/finalizer while the captured PTY reservation remains held.
        tokio::time::timeout(
            gwt_core::deadline_budget::HANG_GUARD,
            owner.command(gwt::project_runtime::events::OwnerCommand::Close {
                id: probe.id,
                incarnation: probe.incarnation,
            }),
        )
        .await
    });
    drop(reservation);
    assert!(
        closed_while_reserved.is_ok(),
        "owner writer teardown must finish while the worker-held reservation is still held"
    );
    closed_while_reserved.unwrap().expect("actual owner close");
    assert!(old_generation.write_input(b"late submit").is_err());
}

#[test]
fn terminal_agent_error_invalidates_input_even_when_pane_is_kept_for_diagnostics() {
    retained_diagnostic_contract(None);
}

#[test]
fn explicit_restart_drains_retained_diagnostic_before_exact_restore() {
    retained_diagnostic_contract(Some(RetainedRestart::Button));
}

/// SPEC #3340 AC-007: the same window and conversation come back, and the
/// written words are the first thing the agent reads.
#[test]
fn words_written_to_a_stopped_agent_reach_its_resumed_conversation() {
    retained_diagnostic_contract(Some(RetainedRestart::Words("Continue from here.")));
}

enum RetainedRestart {
    Button,
    Words(&'static str),
}

fn retained_diagnostic_contract(restart: Option<RetainedRestart>) {
    use gwt::project_runtime::{
        events::{OwnerCommand, OwnerEvent},
        test_support::ProjectOwnerHarness,
    };
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    run_git(
        &repo,
        &[
            "-c",
            "user.name=Prompt fixture",
            "-c",
            "user.email=prompt@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "prompt fixture",
        ],
    );
    seed_owner_fixture_roster(&repo, 1);
    configure_owner_fixture_tools(&repo, &["pane-contract-fixture"]);
    if restart.is_some() {
        gwt_agent::save_stored_custom_agents_to_path(
            &gwt_core::paths::gwt_config_path(),
            &[gwt_agent::StoredCustomAgent::new(
                super::pane_control_tests::control_custom_agent(),
            )],
        )
        .expect("persist the actual Custom provider used by saved-Session restart");
    }
    let owner = owner_fixture_block_on(ProjectOwnerHarness::start(&repo)).unwrap();
    let mut config = super::pane_control_tests::control_launch_config(&repo, 42);
    config.pending_initial_prompt =
        Some("Retain this actual launch prompt until physical exit.".into());
    config.args = if cfg!(windows) {
        vec![
            "-NoProfile".into(),
            "-Command".into(),
            "[Console]::WriteLine('GWT_INPUT_CLOSE_PROVIDER_READY'); while ($null -ne [Console]::ReadLine()) {}".into(),
        ]
    } else {
        vec![
            "-c".into(),
            "stty -echo -icanon -isig; printf 'GWT_INPUT_CLOSE_PROVIDER_READY\\n'; exec cat >/dev/null".into(),
        ]
    };
    let worktree = config.working_dir.clone().unwrap();
    let probe = super::pane_control_tests::control_owner_launch(&owner, "diagnostic", config);
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Observe the actual provider, rather than killing its pre-exec start gate; the marker establishes ordering.
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let snapshot = owner
                    .command(OwnerCommand::Snapshot {
                        id: probe.id.clone(),
                        incarnation: probe.incarnation,
                    })
                    .await
                    .unwrap();
                if snapshot["screen"]
                    .as_str()
                    .is_some_and(|screen| screen.contains("GWT_INPUT_CLOSE_PROVIDER_READY"))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the actual diagnostic provider must start");
    });
    let tab = sample_project_tab(
        "tab-1",
        "Repo",
        repo.clone(),
        ProjectKind::Git,
        &[WindowPreset::Agent],
    );
    let mut gui = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    gui.blocking_tasks = BlockingTaskSpawner::queued().0;
    let gui_id = combined_window_id("tab-1", &gui.tabs[0].workspace.persisted().windows[0].id);
    let context = gui.test_context();
    let identity = owner.client().identity().unwrap().clone();
    let state = gui.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = Some(identity.clone());
    let snapshot = owner_fixture_block_on(owner.command(OwnerCommand::Snapshot {
        id: probe.id.clone(),
        incarnation: probe.incarnation,
    }))
    .unwrap();
    gui.install_remote_owner_projection(
        &context,
        &gui_id,
        owner.client(),
        serde_json::from_value(snapshot).unwrap(),
        probe.session.clone(),
    );
    let mut observed = owner.subscribe();
    let generation = probe
        .writer
        .as_ref()
        .expect("actual owner writer")
        .handle
        .clone();
    let prompt_paths: Vec<_> = fs::read_dir(worktree.join(".gwt/tmp"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("initial-prompt-")
        })
        .collect();
    assert_eq!(
        prompt_paths.len(),
        1,
        "the production launch must own its prompt file"
    );
    let prompt_path = &prompt_paths[0];
    let session = probe.session.as_ref().unwrap();
    if restart.is_some() {
        let hook = serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "retained-diagnostic-native",
            "cwd": session.worktree_path,
        })
        .to_string();
        probe.with_agent_environment(|| {
            gwt::daemon_runtime::handle_runtime_state("SessionStart", &hook).unwrap();
            gwt::daemon_runtime::handle_forward_for_event("SessionStart", &hook).unwrap();
        });
        let learned = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id)),
        )
        .unwrap();
        assert_eq!(
            learned.exact_resume_session_id(),
            Some("retained-diagnostic-native")
        );
        assert!(learned
            .session_history
            .iter()
            .any(|entry| entry.agent_session_id == "retained-diagnostic-native"));
    }
    let mut idle = runtime_hook_state_for_event("Idle", "Stop", &session.id);
    idle.project_root = Some(repo.display().to_string());
    idle.branch = Some(session.branch.clone());
    owner.transport_event(gwt::project_transport::TransportEvent::RuntimeHook(idle));
    owner_fixture_block_on(
        owner.pane_event(gwt::pane_runtime::PaneRuntimeEvent::Status {
            id: probe.id.clone(),
            incarnation: probe.incarnation,
            status: WindowProcessStatus::Error,
            detail: Some("PTY process read failed".into()),
            exit_confirmed: false,
        }),
    )
    .unwrap();
    let retained = owner_fixture_block_on(owner.probe(&probe.id, probe.incarnation)).unwrap();
    assert!(
        Arc::ptr_eq(&retained.pane, &probe.pane),
        "the final pane remains available for diagnostics"
    );
    assert!(retained.policy.recoverable_error);
    assert!(retained.writer.is_none());
    assert!(
        generation.write_input(b"late PM body").is_err(),
        "a delivery prepared before terminal status must not begin a later physical write"
    );
    assert!(
        prompt_path.exists(),
        "an unconfirmed transport error must retain the prompt"
    );

    {
        // Keep EOF from copying a pre-reap Running status while the actual
        // process exits; terminal retirement must not depend on that race.
        let mut exited = probe.pane.lock().unwrap();
        assert!(probe
            .pty
            .terminate_and_wait_for_tree(Duration::from_secs(2))
            .unwrap());
        probe.pty.wait().unwrap();
        exited.check_status().unwrap();
    }
    assert_ne!(probe.pane.lock().unwrap().last_exit().unwrap().exit_code, 0);
    owner_fixture_block_on(
        owner.pane_event(gwt::pane_runtime::PaneRuntimeEvent::Status {
            id: probe.id.clone(),
            incarnation: probe.incarnation,
            status: WindowProcessStatus::Error,
            detail: Some("PTY process exited".into()),
            exit_confirmed: true,
        }),
    )
    .unwrap();
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Observe confirmed exit before testing the retained diagnostic; recovery intentionally waits for an explicit close.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let event = observed.recv().await.unwrap();
                let terminal = matches!(&event, OwnerEvent::Status { id, incarnation, exit_confirmed: true, .. }
                    if id == &probe.id && *incarnation == probe.incarnation);
                gui.handle_project_owner_event(&context, 1, &identity, event);
                if terminal {
                    break;
                }
            }
        })
        .await
        .expect("the exact native diagnostic exit must be confirmed");
    });
    let retained = owner_fixture_block_on(owner.probe(&probe.id, probe.incarnation)).unwrap();
    assert!(retained.policy.recoverable_error);
    assert!(retained.writer.is_none());
    assert!(probe.pty.try_wait().unwrap().is_some());
    assert!(gui.tracked_window_exists(&gui_id));
    assert_eq!(gui.runtimes[&gui_id].incarnation, probe.incarnation);
    assert_eq!(gui.runtimes[&gui_id].owner_pane_id, probe.id);
    let mut reconnect =
        gui.handle_frontend_event("diagnostic-client".into(), FrontendEvent::FrontendReady);
    reconnect.extend(drain_owner_snapshot_completions(&mut gui));
    assert!(
        reconnect.iter().any(|event| matches!(&event.event,
        BackendEvent::TerminalSnapshot { id, .. } if id == &gui_id)),
        "the read-only diagnostic screen must survive the physical process exit"
    );
    assert!(
        !prompt_path.exists(),
        "confirmed exit must release the prompt even while diagnostics remain"
    );
    assert!(generation
        .write_input(b"late input after confirmed exit")
        .is_err());
    if let Some(restart) = restart {
        gui.sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        gui.blocking_tasks = spawner;
        let source =
            gwt_agent::Session::load(&gui.sessions_dir.join(format!("{}.toml", session.id)))
                .unwrap();
        assert_eq!(
            source.exact_resume_session_id(),
            Some("retained-diagnostic-native")
        );
        match restart {
            RetainedRestart::Button => {
                gui.restart_window_events("client-1", &gui_id);
            }
            RetainedRestart::Words(text) => {
                let events = gui.handle_frontend_event(
                    "client-1".into(),
                    FrontendEvent::ContinueSession {
                        operation_id: "words".into(),
                        session_id: session.id.clone(),
                        text: text.into(),
                    },
                );
                assert!(
                    events.iter().any(|event| matches!(&event.event,
                        BackendEvent::SessionContinueResult {
                            outcome: gwt::session_history::SessionContinueOutcome::Started,
                            window_id: Some(window),
                            ..
                        } if window == &gui_id)),
                    "{events:?}"
                );
            }
        }
        assert!(
            gui.active_agent_sessions.contains_key(&gui_id),
            "routing must keep the old source reserved until the exact Closed ACK"
        );
        assert!(
            gui.pending_launch_completions.contains_key(&gui_id),
            "a confirmed retained diagnostic must reach the existing owner launch adapter"
        );
        let events = drain_owner_launch_fixtures(&mut gui, &tasks);
        assert!(
            gui.runtimes.contains_key(&gui_id),
            "actual restore receipts: {events:?}"
        );
        let projection = &gui.runtimes[&gui_id];
        assert_eq!(projection.owner_identity, identity);
        let successor =
            owner_fixture_block_on(owner.probe(&projection.owner_pane_id, projection.incarnation))
                .expect("the captured owner owns the exact replacement projection");
        assert!(
            successor.incarnation > probe.incarnation,
            "actual restore receipts: {events:?}"
        );
        assert_eq!(
            successor
                .session
                .as_ref()
                .unwrap()
                .exact_resume_session_id(),
            source.exact_resume_session_id()
        );
        assert_eq!(
            successor.session.as_ref().unwrap().agent_member_id,
            source.agent_member_id
        );
        if let RetainedRestart::Words(text) = restart {
            assert_eq!(
                successor
                    .session
                    .as_ref()
                    .unwrap()
                    .launch_args
                    .last()
                    .map(String::as_str),
                Some(text)
            );
        }
        assert!(probe.pty.tree_exit_confirmed());
        assert!(owner_fixture_block_on(owner.probe(&probe.id, probe.incarnation)).is_err());
        assert!(generation.write_input(b"late input after restart").is_err());
        assert!(successor.pty.try_wait().unwrap().is_none());
        owner_fixture_block_on(owner.command(OwnerCommand::Close {
            id: successor.id.clone(),
            incarnation: successor.incarnation,
        }))
        .expect("close the exact successor through its captured physical owner");
        assert!(successor.pty.tree_exit_confirmed());
        owner_fixture_block_on(owner.shutdown());
        return;
    }
    owner_fixture_block_on(owner.command(OwnerCommand::Close {
        id: probe.id.clone(),
        incarnation: probe.incarnation,
    }))
    .unwrap();
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Await the exact explicit-close receipt after all retained-diagnostic assertions.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let event = observed.recv().await.unwrap();
                let closed = matches!(&event, OwnerEvent::Closed { id, incarnation, error: None, .. }
                    if id == &probe.id && *incarnation == probe.incarnation);
                gui.handle_project_owner_event(&context, 1, &identity, event);
                if closed {
                    break;
                }
            }
        })
        .await
        .expect("the exact retained diagnostic must close");
    });
    assert!(owner_fixture_block_on(owner.probe(&probe.id, probe.incarnation)).is_err());
    assert!(!gui.active_agent_sessions.contains_key(&gui_id));
    assert!(generation.write_input(b"late input after Closed").is_err());
    owner_fixture_block_on(owner.shutdown());
}

#[test]
fn blocking_task_spawner_propagates_scoped_gwt_home() {
    let home = tempdir().expect("isolated gwt home");
    let _gwt_home = ScopedGwtHome::set(home.path());
    let expected = home.path().join(".gwt");
    let spawner = BlockingTaskSpawner::thread();
    let (observed_tx, observed_rx) = mpsc::channel();

    spawner.spawn(move || {
        observed_tx
            .send(gwt_core::paths::gwt_home())
            .expect("report worker gwt home");
    });

    assert_eq!(
        observed_rx.recv().expect("worker reports gwt home"),
        expected
    );
}

#[test]
fn blocking_task_spawner_returns_before_a_stalled_task_finishes() {
    let spawner = BlockingTaskSpawner::thread();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (finished_tx, finished_rx) = mpsc::channel();
    let (spawn_returned_tx, spawn_returned_rx) = mpsc::channel();

    let caller = thread::spawn(move || {
        spawner.spawn(move || {
            started_tx.send(()).expect("signal stalled task start");
            release_rx.recv().expect("release stalled task");
            finished_tx
                .send(())
                .expect("signal stalled task completion");
        });
        spawn_returned_tx.send(()).expect("signal spawn returned");
    });

    started_rx.recv().expect("stalled task starts");
    let returned_before_release = spawn_returned_rx
        // test-hygiene: allow-wall-clock-deadline Hang guard only: it ends a spawn that waits for the stalled task.
        .recv_timeout(gwt_core::deadline_budget::HANG_GUARD)
        .is_ok();
    let finished_before_release = finished_rx.try_recv();
    release_tx.send(()).expect("release stalled task");
    caller.join().expect("join spawn caller");

    assert!(
        returned_before_release,
        "spawn must return while the task is blocked"
    );
    assert!(matches!(
        finished_before_release,
        Err(mpsc::TryRecvError::Empty)
    ));
    finished_rx
        .recv()
        .expect("stalled task eventually completes");
}

#[test]
fn app_runtime_rejects_removed_legacy_memo_window_creation() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.create_window_events(&runtime.test_context(), WindowPreset::Memo, None);

    assert!(events.is_empty());
    assert!(runtime.window_lookup.is_empty());
    assert!(runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .is_empty());
}

#[test]
fn app_runtime_legacy_issue_create_routes_to_issues_and_opens_a_screen_once() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::NonRepo, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    for preset in [
        WindowPreset::Issue,
        WindowPreset::Scheduler,
        WindowPreset::Spec,
        WindowPreset::Work,
        WindowPreset::Branches,
    ] {
        let events = runtime.create_window_events(&runtime.test_context(), preset, None);
        assert!(!events.is_empty());
        for window in &runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
        {
            assert_eq!(window.preset, WindowPreset::Issue);
            assert_eq!(window.title, "Tasks");
        }
    }
    let before = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .len();
    for _ in 0..2 {
        runtime.create_window_events(&runtime.test_context(), WindowPreset::Settings, None);
    }
    assert_eq!(
        runtime
            .tab("tab-1")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .len(),
        before + 1,
        "a screen that is open is shown again, not opened twice"
    );
}

#[test]
fn app_runtime_work_singleton_reuses_create_before_hydration() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let owner = Arc::new(owner_fixture_block_on(production_owner_fixture(&repo)));
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.test_project_owners.insert(repo.clone(), owner);

    let first_events =
        runtime.create_window_events(&runtime.test_context(), WindowPreset::Work, None);
    let first = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .first()
        .expect("first Work window")
        .clone();

    let repeated_events =
        runtime.create_window_events(&runtime.test_context(), WindowPreset::Work, None);
    let windows = &runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows;

    assert_eq!(
        windows.len(),
        1,
        "repeated Work create must reuse the window"
    );
    assert_eq!(windows[0].id, first.id);
    assert_eq!(windows[0].preset, WindowPreset::Issue);
    assert!(
        windows[0].z_index > first.z_index,
        "reuse must raise the existing Work window"
    );
    assert_eq!(runtime.window_lookup.len(), 1);
    assert!(
        runtime.runtimes.is_empty(),
        "Work reuse must not start a PTY"
    );
    assert!(first_events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    assert!(repeated_events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    assert!(
        !repeated_events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::TerminalStatus { .. })),
        "reuse must not re-enter the runtime start/status path"
    );

    assert!(runtime.persist_dispatcher.wait_idle());
    let persisted =
        load_workspace_state(&workspace_state_path(&repo)).expect("persisted Work singleton state");
    assert_eq!(persisted.windows.len(), 1);
    assert_eq!(persisted.windows[0].id, first.id);
}

/// Run the queued decision-queue workers and feed their completions through
/// the production handlers, the way the event loop does.
pub(super) fn drain_decision_queue(runtime: &mut AppRuntime) -> Vec<OutboundEvent> {
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued decision fixture workers");
    };
    let tasks = Arc::clone(tasks);
    let AppEventProxy::Stub(completions) = &runtime.proxy else {
        panic!("decision fixture event sink");
    };
    let completions = Arc::clone(completions);
    let mut events = Vec::new();
    loop {
        let queued = std::mem::take(&mut *tasks.lock().unwrap());
        let had_tasks = !queued.is_empty();
        for task in queued {
            task();
        }
        let completed = std::mem::take(&mut *completions.lock().unwrap());
        let had_completions = !completed.is_empty();
        for event in completed {
            match runtime.accept_project_completion(event) {
                Some(UserEvent::DecisionAnswersPending {
                    project_root,
                    deliveries,
                }) => events.extend(runtime.deliver_decision_answers(&project_root, deliveries)),
                Some(UserEvent::FirstOrderAgreed {
                    project_root,
                    not_started,
                }) => events.extend(runtime.start_with_the_first_order(&project_root, not_started)),
                Some(UserEvent::Dispatch(dispatched)) => events.extend(dispatched),
                Some(UserEvent::RemoteRuntimeCommandComplete(completion)) => {
                    events.extend(runtime.handle_remote_runtime_command_complete(*completion))
                }
                _ => {}
            }
        }
        if !had_tasks && !had_completions {
            break;
        }
    }
    events
}

fn decision_registration(session_id: &str, target: &str) -> gwt_core::decision_queue::Registration {
    gwt_core::decision_queue::Registration {
        issue: Some(7742),
        kind: Some("product".into()),
        target: Some(target.into()),
        question: Some("Which storage should the queue use?".into()),
        materials: Some("Both options pass the existing tests.".into()),
        options: vec!["Keep JSON".into(), "Move to SQLite".into()],
        option_effects: Vec::new(),
        recommendation: Some("Keep JSON".into()),
        against: Some("None found".into()),
        unknowns: Some("None".into()),
        reason: None,
        session_id: Some(session_id.into()),
        from_pm: false,
        ask_for_the_whole: false,
    }
}

/// pm-agent FR-229: an agent that freed its place while it waited goes on when
/// the Project Manager queues its Issue again, so the answer wakes the PM.
#[test]
fn an_answer_for_an_agent_that_ended_is_work_for_the_pm() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let waits = || {
        crate::app_runtime::pm::pm_standing_durable_work(&repo)
            .into_iter()
            .filter(|work| work.starts_with("answered:"))
            .collect::<Vec<_>>()
    };
    let ask = |session: &str, target: &str| {
        queue::register(&repo, &decision_registration(session, target)).unwrap();
        let open = queue::list(&repo, None, true).unwrap();
        open.into_iter()
            .find(|item| item.target == target)
            .unwrap()
            .id
    };
    let ended = ask("planner", "storage");
    let running = ask("builder", "colour");
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::mutate_scheduler_prefs(&path, |prefs| {
        prefs.autonomous_records.push(
            serde_json::from_value(serde_json::json!({"issue_number": 7742, "work_failure": {
                "failed_at": "2027-01-02T00:00:00Z", "message": "blocked", "session_id": "planner",
            }}))
            .unwrap(),
        );
    })
    .unwrap();
    assert!(waits().is_empty(), "the question is still open");

    for id in [&ended, &running] {
        queue::answer(&repo, id, "Keep JSON", queue::AnsweredBy::User).unwrap();
    }
    assert_eq!(waits(), [format!("answered:7742:{ended}")]);
}

/// first-run-setup FR-051, AC-039: the yes to the first order starts the
/// project, and nothing else does.
#[test]
fn a_yes_to_the_first_order_starts_the_project_unless_a_person_stopped_it() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    gwt::overall_pm::set_enabled(true).unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let open = || {
        let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
        runtime
    };
    let mut runtime = open();
    let project = runtime.test_context().project_key.as_str().to_string();
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::mutate_scheduler_prefs(&path, |prefs| {
        prefs.set_launch_profile_pool(vec![claude_scheduler_launch_profile()]);
    })
    .unwrap();
    gwt::hold_until_first_order(&repo, false).unwrap();
    let codex = gwt_config::home::user_home().unwrap().join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    let plan = r#"{"tokens":{"refresh_token":"fixture"}}"#;
    std::fs::write(codex.join("auth.json"), plan).unwrap();
    gwt::execution_environments::mutate(|store| {
        store.register_account("codex");
        Ok(())
    })
    .unwrap();
    let enabled = || gwt::load_scheduler_prefs(&path).unwrap().enabled;
    let mut answer = |option: usize, before: &dyn Fn()| {
        let card = gwt::scheduler::propose_first_order(&repo, "#41, then #42").unwrap();
        before();
        runtime.handle_frontend_event(
            "origin".into(),
            FrontendEvent::AnswerDecision {
                id: project.clone(),
                request_id: 5,
                decision_id: card.id,
                answer: card.options[option].clone(),
                sure: false,
            },
        );
        let told = drain_decision_queue(&mut runtime);
        let told: Vec<String> = told
            .iter()
            .filter_map(|event| match (&event.target, &event.event) {
                (DispatchTarget::Hub, BackendEvent::ProjectStartRefused { message, .. }) => {
                    Some(format!("home: {message}"))
                }
                (DispatchTarget::Project(_), BackendEvent::ProjectStartRefused { message, .. }) => {
                    Some(format!("project: {message}"))
                }
                _ => None,
            })
            .collect();
        (card.question, told.join("\n"))
    };
    let (said, _) = answer(1, &|| {});
    assert!(
        said.contains("As soon as you agree") && said.contains("your plan"),
        "{said}"
    );
    assert!(!enabled(), "another answer is no yes");

    // Stop, pressed while the question waited, wins over the answer.
    let again = || {
        gwt::mutate_scheduler_prefs(&path, |prefs| {
            prefs.start_gate = Default::default();
            prefs.person_stops = Default::default();
            prefs.enabled = false;
        })
        .unwrap();
        std::fs::remove_file(gwt_core::decision_queue::queue_path(&repo)).unwrap();
        gwt::hold_until_first_order(&repo, false).unwrap();
    };
    let (_, told) = answer(0, &|| {
        gwt::scheduler::stop_project_for_person(&repo).unwrap()
    });
    assert!(!enabled());
    assert!(
        told.contains("home: Repo: You agreed") && told.contains("project: You agreed"),
        "{told}"
    );

    again();
    let (_, told) = answer(0, &|| {});
    assert!(enabled(), "no press of Start is needed: {told}");
    assert_eq!(told, "");

    // gwt closed between the yes and the start: it starts when gwt is back,
    // also where only the answer itself was saved.
    let agree = || {
        let card = gwt::scheduler::propose_first_order(&repo, "#41, then #42").unwrap();
        let yes = card.options[0].as_str();
        let user = gwt_core::decision_queue::AnsweredBy::User;
        gwt_core::decision_queue::answer(&repo, &card.id, yes, user).unwrap();
    };
    for taken in [true, false] {
        again();
        agree();
        if taken {
            gwt::take_start_answers(&repo).unwrap();
        }
        assert!(!enabled());
        let mut runtime = open();
        runtime.scan_decision_answers();
        drain_decision_queue(&mut runtime);
        assert!(enabled(), "answer taken over before: {taken}");
    }

    // Nobody pressed Start then, so the project hears why it did not start.
    again();
    agree();
    gwt::mutate_scheduler_prefs(&path, |prefs| prefs.set_launch_profile_pool(vec![])).unwrap();
    let mut tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    tab.migration_pending = true;
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    runtime.scan_decision_answers();
    let told = drain_decision_queue(&mut runtime);
    assert!(!enabled());
    let hears = |target: &DispatchTarget| {
        told.iter().any(|event| {
            event.target == *target
                && matches!(&event.event, BackendEvent::ProjectStartRefused { message, .. }
                    if message.contains("Change the layout"))
        })
    };
    let key = runtime.test_context().project_key;
    assert!(hears(&DispatchTarget::Hub) && hears(&DispatchTarget::Project(key)));
}

/// first-run-setup FR-051: a Stop pressed while the agents' settings are being
/// saved wins over the yes from before it, and without one the start follows.
#[test]
fn a_stop_during_a_save_of_the_agents_wins_over_the_yes_to_the_first_order() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    gwt::overall_pm::set_enabled(true).unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let codex = gwt_config::home::user_home().unwrap().join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    let plan = r#"{"tokens":{"refresh_token":"fixture"}}"#;
    std::fs::write(codex.join("auth.json"), plan).unwrap();
    gwt::execution_environments::mutate(|store| {
        store.register_account("codex");
        Ok(())
    })
    .unwrap();
    for stopped in [true, false] {
        let _ = std::fs::remove_file(gwt_core::decision_queue::queue_path(&repo));
        let mut prefs = gwt::SchedulerPrefs::default();
        prefs.set_launch_profile_pool(vec![claude_scheduler_launch_profile()]);
        gwt::save_scheduler_prefs(&path, &prefs).unwrap();
        gwt::hold_until_first_order(&repo, false).unwrap();
        let card = gwt::scheduler::propose_first_order(&repo, "#41").unwrap();
        let user = gwt_core::decision_queue::AnsweredBy::User;
        gwt_core::decision_queue::answer(&repo, &card.id, &card.options[0], user).unwrap();
        gwt::take_start_answers(&repo).unwrap();
        assert!(gwt::agreed_first_order_waits_for_the_start(&repo));

        let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let queued = super::scheduler_handoff_tests::queue_scheduler_profile_worker(&mut runtime);
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        runtime.handle_frontend_event(
            "client-1".into(),
            super::scheduler_handoff_tests::scheduler_profile_reasoning_edit(1, "high"),
        );
        assert_eq!(queued.lock().unwrap().len(), 1, "the save runs");
        runtime.start_with_the_first_order(&repo, None);
        if stopped {
            runtime.handle_frontend_event(
                "client-1".into(),
                FrontendEvent::SetSchedulerEnabled { enabled: false },
            );
        }
        super::scheduler_handoff_tests::finish_queued_scheduler_profile_save(&mut runtime);
        let AppEventProxy::Stub(recorded) = &runtime.proxy else {
            panic!("a stub proxy");
        };
        let waiting: Vec<_> = std::mem::take(&mut *recorded.lock().unwrap());
        assert!(
            !waiting
                .iter()
                .any(|event| matches!(recorded_project_payload(event), UserEvent::Frontend { .. })),
            "no press of Start waits for the save"
        );
        runtime.scan_decision_answers();
        drain_decision_queue(&mut runtime);
        let enabled = gwt::load_scheduler_prefs(&path).unwrap().enabled;
        assert_eq!(enabled, !stopped);
    }
}

/// first-run-setup FR-051: turning the work off after the yes wins over it,
/// also when gwt could not save the switch in time and said so.
#[test]
fn a_switch_off_that_was_not_saved_wins_over_the_yes_to_the_first_order() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    gwt::overall_pm::set_enabled(true).unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let codex = gwt_config::home::user_home().unwrap().join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    let plan = r#"{"tokens":{"refresh_token":"fixture"}}"#;
    std::fs::write(codex.join("auth.json"), plan).unwrap();
    gwt::execution_environments::mutate(|store| {
        store.register_account("codex");
        Ok(())
    })
    .unwrap();
    let enabled = || gwt::load_scheduler_prefs(&path).unwrap().enabled;
    let open = || {
        let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
        runtime
    };
    let scan = |runtime: &mut AppRuntime| {
        runtime.scan_decision_answers();
        drain_decision_queue(runtime);
    };
    let ask = || {
        let _ = std::fs::remove_file(gwt_core::decision_queue::queue_path(&repo));
        let mut prefs = gwt::SchedulerPrefs::default();
        prefs.set_launch_profile_pool(vec![claude_scheduler_launch_profile()]);
        gwt::save_scheduler_prefs(&path, &prefs).unwrap();
        gwt::hold_until_first_order(&repo, false).unwrap();
        gwt::scheduler::propose_first_order(&repo, "#41").unwrap()
    };
    let agree = |card: &gwt_core::decision_queue::DecisionItem| {
        let user = gwt_core::decision_queue::AnsweredBy::User;
        gwt_core::decision_queue::answer(&repo, &card.id, &card.options[0], user).unwrap();
        gwt::take_start_answers(&repo).unwrap();
    };
    // The switch gets no time to be saved, as when gwtd does not answer.
    let press_in_vain = |runtime: &mut AppRuntime, press: FrontendEvent| {
        let time = std::mem::take(&mut runtime.scheduler_fallback_commit_timeout);
        let events = runtime.handle_frontend_event("client-1".into(), press);
        runtime.scheduler_fallback_commit_timeout = time;
        assert!(
            events.iter().any(|event| matches!(&event.event,
                BackendEvent::SchedulerToast { level, .. } if level == "error")),
            "the person hears that it failed: {events:?}"
        );
        let saved = gwt::load_scheduler_prefs(&path).unwrap();
        assert!(saved.autonomous_mode && saved.person_stops.is_empty());
    };
    for press in [
        FrontendEvent::SetSchedulerAutonomousMode { enabled: false },
        FrontendEvent::SetSchedulerEnabled { enabled: false },
        FrontendEvent::SetProjectAutonomy {
            project_key: None,
            running: false,
            automatic: false,
            force_stop: None,
            now: false,
        },
    ] {
        agree(&ask());
        assert!(gwt::agreed_first_order_waits_for_the_start(&repo));
        let mut runtime = open();
        press_in_vain(&mut runtime, press);
        // The start was already on its way.
        runtime.start_with_the_first_order(&repo, None);
        assert!(!enabled());
        // Stop on Home pauses the PM first. The PM working again is no Start.
        let pm = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
        let mut pm_prefs = gwt::pm_registry::load_pm_prefs(&pm).unwrap();
        pm_prefs.settings.paused = false;
        gwt::pm_registry::save_pm_prefs(&pm, &pm_prefs).unwrap();
        scan(&mut runtime);
        assert!(!enabled());
        // Also after gwt was opened again. Only Start starts it then.
        let mut runtime = open();
        scan(&mut runtime);
        assert!(!enabled());
        runtime.handle_frontend_event(
            "client-1".into(),
            FrontendEvent::SetSchedulerEnabled { enabled: true },
        );
        assert!(enabled());
    }

    // A yes from after the switch is newer than it.
    let card = ask();
    let mut runtime = open();
    press_in_vain(
        &mut runtime,
        FrontendEvent::SetSchedulerAutonomousMode { enabled: false },
    );
    agree(&card);
    scan(&mut runtime);
    assert!(enabled());
}

/// The session that waits was restarted since: its conversation runs in another
/// session, and the answer goes there.
#[test]
fn a_decision_answer_follows_the_conversation_that_waits() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    runtime.runtimes.get_mut(&window_id).unwrap().status = WindowProcessStatus::Running;
    let repo = temp.path().join("browser-input-project");
    let mut session = probe.session.as_ref().unwrap().clone();
    let item = queue::register(&repo, &decision_registration("session-before", "storage"))
        .unwrap()
        .item;
    queue::answer(&repo, &item.id, "1. Keep JSON", queue::AnsweredBy::User).unwrap();
    runtime.scan_decision_answers();
    drain_decision_queue(&mut runtime);
    assert_eq!(queue::pending_deliveries(&repo).unwrap().len(), 1);

    session.restore_source_session_id = Some("session-before".into());
    session.save(&runtime.sessions_dir).unwrap();
    runtime.scan_decision_answers();
    drain_decision_queue(&mut runtime);
    assert!(queue::pending_deliveries(&repo).unwrap().is_empty());

    // Another tool took the work over at the limit of the one that asked.
    session.restore_source_session_id = None;
    session.took_over_from = Some("session-of-another-tool".into());
    session.save(&runtime.sessions_dir).unwrap();
    let asked = decision_registration("session-of-another-tool", "format");
    let item = queue::register(&repo, &asked).unwrap().item;
    queue::answer(&repo, &item.id, "1. Keep JSON", queue::AnsweredBy::User).unwrap();
    runtime.scan_decision_answers();
    drain_decision_queue(&mut runtime);
    assert!(queue::pending_deliveries(&repo).unwrap().is_empty());
}

/// decision-queue FR-026: an agent that is still starting loses what is typed
/// into it, so its answer waits until it has started, or for two minutes.
#[test]
fn a_decision_answer_waits_until_its_agent_has_started() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let repo = temp.path().join("browser-input-project");
    let session_id = probe.session.as_ref().unwrap().id.clone();
    let is = |runtime: &mut AppRuntime, status| {
        runtime.runtimes.get_mut(&window_id).unwrap().status = status;
    };
    let answered = |target: &str| {
        let item = queue::register(&repo, &decision_registration(&session_id, target))
            .unwrap()
            .item;
        queue::answer(&repo, &item.id, "1. Keep JSON", queue::AnsweredBy::User).unwrap();
    };
    let waiting = |runtime: &mut AppRuntime| {
        runtime.scan_decision_answers();
        drain_decision_queue(runtime);
        queue::pending_deliveries(&repo).unwrap().len()
    };

    is(&mut runtime, WindowProcessStatus::Starting);
    answered("storage");
    assert_eq!(waiting(&mut runtime), 1);
    is(&mut runtime, WindowProcessStatus::Running);
    assert_eq!(waiting(&mut runtime), 0);

    // A tool that never says that it has started.
    is(&mut runtime, WindowProcessStatus::Starting);
    answered("format");
    assert_eq!(waiting(&mut runtime), 1);
    for (_, since) in runtime.decision_answers_held.values_mut() {
        *since -= std::time::Duration::from_secs(120);
    }
    assert_eq!(waiting(&mut runtime), 0);
    assert!(runtime.decision_answers_held.is_empty());
}

/// Issue #7742 AC-2: the answer goes from gwtd straight into the pane of the
/// session that waits for it. No PM session takes part in the delivery.
#[test]
fn decision_answer_is_delivered_to_the_waiting_session_without_a_pm() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    runtime.runtimes.get_mut(&window_id).unwrap().status = WindowProcessStatus::Running;
    let repo = temp.path().join("browser-input-project");
    let session_id = probe.session.as_ref().unwrap().id.clone();
    // The PM is gone: neither the registry nor this runtime knows one.
    gwt::pm_registry::deregister_pm(
        &gwt::pm_registry::pm_prefs_path_for_repo_path(&repo),
        &session_id,
    )
    .unwrap();
    let context = runtime.test_context();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_sessions
        .clear();
    assert!(
        runtime.pm_session_for_root(&repo).is_none(),
        "the delivery must not depend on a running PM"
    );
    let item = queue::register(&repo, &decision_registration(&session_id, "storage"))
        .unwrap()
        .item;
    let queued = runtime.handle_frontend_event(
        "origin".into(),
        FrontendEvent::AnswerDecision {
            id: window_id.clone(),
            request_id: 5,
            decision_id: item.id.clone(),
            answer: "1. Keep JSON".into(),
            sure: false,
        },
    );
    assert!(
        queued.is_empty(),
        "the answer is recorded off the event loop"
    );
    // The answer is durable before any pane is written.
    {
        let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
            panic!("queued decision fixture workers");
        };
        let queued = std::mem::take(&mut *tasks.lock().unwrap());
        for task in queued {
            task();
        }
    }
    assert_eq!(queue::pending_deliveries(&repo).unwrap().len(), 1);
    let events = drain_decision_queue(&mut runtime);
    let result = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::DecisionResult {
                request_id: 5,
                ok,
                error,
                decisions,
                ..
            } => Some((*ok, error.clone(), decisions.clone())),
            _ => None,
        })
        .expect("the answer is acknowledged to its client");
    assert_eq!((result.0, result.1), (true, None));
    assert_eq!(result.2.unwrap().waiting_count, 0);
    assert!(
        !events
            .iter()
            .any(|event| matches!(&event.event, BackendEvent::WindowCommandError { .. })),
        "the waiting session's own pane accepted the answer: {events:?}"
    );
    // The receipt is written only after the pane owner acknowledged the write.
    assert!(
        queue::pending_deliveries(&repo).unwrap().is_empty(),
        "the answer reached the waiting session and is not delivered again"
    );
    assert!(runtime.decision_answers_in_flight.is_empty());
    runtime.scan_decision_answers();
    assert!(drain_decision_queue(&mut runtime).is_empty());

    // The user takes the answer back: the same session is told to wait, and
    // the next answer reaches it although one already did.
    let again = |runtime: &mut AppRuntime, event: serde_json::Value| {
        runtime.handle_frontend_event("origin".into(), serde_json::from_value(event).unwrap());
        drain_decision_queue(runtime)
    };
    let events = again(
        &mut runtime,
        serde_json::json!({"kind": "reopen_decision", "id": window_id, "request_id": 7, "decision_id": item.id}),
    );
    let waiting = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::DecisionResult {
                ok: true,
                action,
                decisions,
                ..
            } if action == "reopen" => decisions.clone(),
            _ => None,
        })
        .expect("the question is put back");
    assert_eq!(waiting.items[0].id, item.id);
    assert_eq!(waiting.items[0].earlier.len(), 1);
    assert!(queue::pending_deliveries(&repo).unwrap().is_empty());
    again(
        &mut runtime,
        serde_json::json!({"kind": "answer_decision", "id": window_id, "request_id": 8,
            "decision_id": item.id, "answer": "2. Move to SQLite"}),
    );
    assert!(queue::pending_deliveries(&repo).unwrap().is_empty());
    assert_eq!(runtime.decision_answers_sent.len(), 3);

    // A finished task has nobody left who would act on a new answer.
    let cache =
        gwt_github::Cache::new(gwt::issue_cache::issue_cache_root_for_repo_path(&repo).unwrap());
    cache
        .write_snapshot(&gwt_github::IssueSnapshot {
            number: gwt_github::IssueNumber(7742),
            author_login: None,
            title: "Storage".into(),
            body: String::new(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Closed,
            updated_at: gwt_github::UpdatedAt::new("t"),
            comments: Vec::new(),
        })
        .unwrap();
    let events = again(
        &mut runtime,
        serde_json::json!({"kind": "reopen_decision", "id": window_id, "request_id": 9, "decision_id": item.id}),
    );
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::DecisionResult { ok: false, error: Some(error), .. } if error.contains("#7742 is finished"))));

    // An answer recorded by another process (the PM closing a decision through
    // gwtd) is picked up by the scan and delivered the same way.
    let second = queue::register(&repo, &decision_registration(&session_id, "ordering"))
        .unwrap()
        .item;
    queue::answer(&repo, &second.id, "Newest first", queue::AnsweredBy::Pm).unwrap();
    assert_eq!(queue::pending_deliveries(&repo).unwrap().len(), 1);
    // Not while the agent asks something else, or while a person is typing.
    let screen = std::mem::replace(
        &mut runtime.runtimes.get_mut(&window_id).unwrap().screen,
        "Do you want to proceed?\n❯ 1. Yes\n  2. No\n\nEsc to cancel".into(),
    );
    runtime.scan_decision_answers();
    drain_decision_queue(&mut runtime);
    assert_eq!(queue::pending_deliveries(&repo).unwrap().len(), 1);
    runtime.runtimes.get_mut(&window_id).unwrap().screen = screen;
    let typing = |runtime: &AppRuntime, typing| {
        runtime.runtimes[&window_id]
            .has_unsent_user_input
            .store(typing, std::sync::atomic::Ordering::Release)
    };
    typing(&runtime, true);
    runtime.scan_decision_answers();
    drain_decision_queue(&mut runtime);
    assert_eq!(queue::pending_deliveries(&repo).unwrap().len(), 1);
    typing(&runtime, false);
    runtime.scan_decision_answers();
    drain_decision_queue(&mut runtime);
    assert!(queue::pending_deliveries(&repo).unwrap().is_empty());

    // A waiter without a live pane keeps its answer pending instead of losing it.
    let third = queue::register(&repo, &decision_registration("gone-session", "retention"))
        .unwrap()
        .item;
    queue::answer(&repo, &third.id, "Keep all", queue::AnsweredBy::Pm).unwrap();
    runtime.scan_decision_answers();
    drain_decision_queue(&mut runtime);
    assert_eq!(queue::pending_deliveries(&repo).unwrap().len(), 1);

    // A foreign or missing window never reaches another project's queue.
    let refused = runtime.handle_frontend_event(
        "origin".into(),
        FrontendEvent::DeferDecision {
            id: "missing::window".into(),
            request_id: 6,
            decision_id: item.id,
        },
    );
    assert!(refused
        .iter()
        .all(|event| !matches!(&event.event, BackendEvent::DecisionResult { ok: true, .. })));
}

/// Issue #7742 AC-3 / AC-4: the queue belongs to the project. Replacing the PM
/// changes neither the waiting decisions nor their count, and deferring keeps
/// the count while moving the decision to the tail.
#[test]
fn decision_queue_survives_pm_reassignment_and_defer_keeps_the_count() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let repo = temp.path().join("browser-input-project");
    let session_id = probe.session.as_ref().unwrap().id.clone();
    let first = queue::register(&repo, &decision_registration("waiting-agent", "storage"))
        .unwrap()
        .item;
    let second = queue::register(&repo, &decision_registration("waiting-agent", "ordering"))
        .unwrap()
        .item;
    let before = gwt::pm_current::load_decisions(&repo).unwrap();
    assert_eq!(before.waiting_count, 2);

    // The fixture's PM leaves and a different session takes over.
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::deregister_pm(&prefs, &session_id).unwrap();
    assert_eq!(gwt::pm_current::load_decisions(&repo).unwrap(), before);
    let mut replacement = pm_registration_fixture("replacement-pm", &repo);
    replacement.agent_id = "claude".into();
    gwt::pm_registry::try_register_pm(&prefs, replacement, |_| false).unwrap();
    assert_eq!(gwt::pm_current::load_decisions(&repo).unwrap(), before);

    let queued = runtime.handle_frontend_event(
        "origin".into(),
        FrontendEvent::DeferDecision {
            id: window_id,
            request_id: 9,
            decision_id: second.id.clone(),
        },
    );
    assert!(queued.is_empty());
    let events = drain_decision_queue(&mut runtime);
    let after = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::DecisionResult {
                request_id: 9,
                ok: true,
                action,
                decisions,
                ..
            } if action == "defer" => decisions.clone(),
            _ => None,
        })
        .expect("the deferral is acknowledged with the reordered queue");
    assert_eq!(after.waiting_count, 2, "deferring is not a decision");
    assert_eq!(
        after
            .items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        [first.id.as_str(), second.id.as_str()],
        "the deferred decision waits at the tail"
    );
}
